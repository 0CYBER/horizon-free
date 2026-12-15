//! Server text displays: metadata, interpolation, billboard transforms and world text.
use super::Game;
use horizon_assets::item_model::DisplayContext;
use horizon_client::gfx::native_entity::EntityKind;
use horizon_client::{
    gfx::TEXT_POLYGON_OFFSET_OVERLAY,
    items::ItemStack,
    mesher::Vertex,
    text_display::{self, CachedQuads, TextDisplayData},
};
use horizon_protocol::entity_data::Value;
use horizon_world::registry::BlockStateId;

/// What a display shows besides its transformation: its text (in `data`),
/// a block state (`BlockDisplay`) or an item and how it is displayed
/// (`ItemDisplay`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shows {
    Text,
    Block,
    Item,
}

pub(super) struct RemoteTextDisplay {
    pub data: TextDisplayData,
    shows: Shows,
    /// `BlockDisplay.DATA_BLOCK_STATE_ID`.
    block: Option<BlockStateId>,
    /// `ItemDisplay.DATA_ITEM_STACK` and `DATA_ITEM_DISPLAY_ID`.
    item: Option<ItemStack>,
    item_display: u8,
    from: TextDisplayData,
    shown: TextDisplayData,
    position: glam::DVec3,
    previous: glam::DVec3,
    target: glam::DVec3,
    rotation: [f32; 2],
    old_rotation: [f32; 2],
    target_rotation: [f32; 2],
    steps: i32,
    age: i64,
    start: i64,
    duration: i32,
    dirty: bool,
    start_dirty: bool,
    duration_dirty: bool,
    initialized: bool,
    /// `Display.lastProgress`: the progress the last frame drew, where a new
    /// interpolation starts from.
    last_progress: f32,
    /// Local text geometry from the last visited frame; world poses do not
    /// invalidate `TextDisplay.clientDisplayCache` or the glyph vertices.
    lines: Option<CachedQuads>,
    /// `Entity.vehicle`: the mob it rides (`SetPassengers`), which places it
    /// every tick (`positionRider`), as NPC plugins hang a name over a head.
    pub(super) vehicle: Option<u32>,
    /// `Entity.DATA_CUSTOM_NAME` synced by the server.
    pub(super) custom_name: Option<horizon_client::text::Text>,
}

/// `Display.RENDER_STATE_IDS` and `TextDisplay.TEXT_RENDER_STATE_IDS`: the
/// data that updates the interpolated render state. Culling and glow use live metadata.
fn renders(id: u8) -> bool {
    matches!(id, 11..=16 | 18 | 19 | 23..=27)
}

impl RemoteTextDisplay {
    pub fn new(shows: Shows, position: [f64; 3], yaw: f32) -> Self {
        Self {
            data: Default::default(),
            shows,
            block: None,
            item: None,
            item_display: 0,
            from: Default::default(),
            shown: Default::default(),
            position: position.into(),
            previous: position.into(),
            target: position.into(),
            rotation: [yaw, 0.0],
            old_rotation: [yaw, 0.0],
            target_rotation: [yaw, 0.0],
            steps: 0,
            age: 0,
            start: 0,
            duration: 0,
            dirty: true,
            start_dirty: false,
            duration_dirty: false,
            initialized: false,
            last_progress: 0.0,
            lines: None,
            vehicle: None,
            custom_name: None,
        }
    }
    /// `Camera.alignWithEntity`'s view of a display, a server cutscene's
    /// usual camera: its interpolated position and rotation (`Display`'s
    /// `InterpolationHandler` moves both), with `EntityType.*_DISPLAY`'s
    /// `sized(0.0F, 0.0F)` putting its eyes at its feet; it is not living.
    pub(super) fn camera_view(&self) -> horizon_client::camera::CameraEntity {
        horizon_client::camera::CameraEntity {
            position: self.position.to_array(),
            previous: self.previous.to_array(),
            x_rot: self.rotation[1],
            y_rot: self.rotation[0],
            x_rot_o: self.old_rotation[1],
            y_rot_o: self.old_rotation[0],
            eye_height: 0.0,
            living: None,
            mount: None,
        }
    }
    /// Where a passenger of this display sits, this tick and the last
    /// (`Display`'s box is 0 by 0, so its passenger attachment is its feet).
    pub(super) fn seat(&self) -> (glam::DVec3, glam::DVec3) {
        (self.position, self.previous)
    }
    /// `Entity.positionRider` through `setPos`: where its vehicle seats it this
    /// tick. The previous position stays the last tick's, so it moves smoothly
    /// with the vehicle; a teleport's interpolation no longer applies.
    pub(super) fn ride(&mut self, at: glam::DVec3) {
        self.position = at;
        self.target = at;
        self.steps = 0;
    }
    pub(super) fn position(&self) -> glam::DVec3 {
        self.position
    }
    fn progress(&self, partial: f32) -> f32 {
        if self.duration <= 0 {
            1.0
        } else {
            (((self.age - self.start) as f32 + partial) / self.duration as f32).clamp(0.0, 1.0)
        }
    }
    /// The casters this display adds to the shadow pass: its interpolated
    /// shadow radius and strength (`DisplayRenderer.getShadowRadius` and
    /// `DisplayRenderer.getShadowStrength`), if it has any.
    pub(super) fn shadow(&self, partial: f64) -> Option<(glam::DVec3, f32, f32)> {
        horizon_client::shadows::display_caster(
            self.previous.lerp(self.position, partial),
            &self.from,
            &self.shown,
            self.progress(partial as f32),
        )
    }
    /// The entries after `Display`'s: a block state, or an item with its
    /// display context (the stack comes converted by the caller).
    pub fn show(&mut self, values: &[(u8, i32, Value)], item: Option<Option<ItemStack>>) {
        for (id, _, value) in values {
            match (self.shows, id, value) {
                (Shows::Block, 23, Value::Id(state)) => {
                    self.block = Some(BlockStateId(u32::try_from(*state).unwrap_or(0)));
                }
                (Shows::Item, 24, Value::Byte(context)) => self.item_display = *context as u8,
                _ => {}
            }
        }
        if let Some(item) = item
            && self.shows == Shows::Item
        {
            self.item = item;
        }
    }
    pub fn metadata(&mut self, values: &[(u8, i32, Value)]) {
        for (index, _, value) in values {
            match (index, value) {
                (2, Value::OptText(name)) => {
                    self.custom_name = name.as_ref().map(horizon_client::entity_nbt::name_text);
                }
                (2, Value::Text(name)) => {
                    self.custom_name = Some(horizon_client::entity_nbt::name_text(name));
                }
                _ => {}
            }
        }
        self.start_dirty |= values.iter().any(|v| v.0 == 8);
        self.duration_dirty |= values.iter().any(|v| v.0 == 9);
        self.dirty |= values.iter().any(|v| renders(v.0));
        self.data.apply(values);
    }
    fn tick(&mut self) {
        self.age += 1;
        self.previous = self.position;
        self.old_rotation = self.rotation;
        if self.steps > 0 {
            self.position += (self.target - self.position) / f64::from(self.steps);
            for i in 0..2 {
                self.rotation[i] +=
                    angle(self.target_rotation[i] - self.rotation[i]) / self.steps as f32;
            }
            self.steps -= 1;
        }
        if self.start_dirty {
            self.start = self.age + i64::from(self.data.interpolation_delay);
        }
        if self.duration_dirty {
            self.duration = self.data.interpolation_duration;
        }
        if self.dirty {
            self.from = if self.initialized && self.duration > 0 {
                self.shown.blend(&self.from, self.last_progress)
            } else {
                self.data.clone()
            };
            self.shown = self.data.clone();
            self.initialized = true;
        }
        self.dirty = false;
        self.start_dirty = false;
        self.duration_dirty = false;
    }
    fn move_to(&mut self, position: [f64; 3], rotation: Option<(f32, f32)>) {
        self.target = position.into();
        if let Some((yaw, pitch)) = rotation {
            self.target_rotation = [yaw, pitch];
        }
        self.steps = self.data.teleport_duration.clamp(0, 59);
        if self.steps == 0 {
            self.position = self.target;
            self.previous = self.target;
            self.rotation = self.target_rotation;
            self.old_rotation = self.rotation;
        }
    }
}
fn angle(d: f32) -> f32 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

impl Game<'_> {
    pub(super) fn move_remote_text_display(
        &mut self,
        id: i32,
        position: [f64; 3],
        rotation: Option<(f32, f32)>,
    ) {
        if let Some(d) = self.text_displays.get_mut(&id) {
            d.move_to(position, rotation);
        }
    }
    pub(super) fn tick_text_displays(&mut self) {
        for display in self.text_displays.values_mut() {
            display.tick();
        }
    }
    /// The active camera's yaw and pitch as `DisplayRenderer` reads them
    /// (`Camera.yRot` / `Camera.xRot`), covering a spectated entity's view,
    /// third-person front mirroring, a bed's view, a mod's camera pose, and
    /// Studio freecam rather than the local player's own look.
    fn display_camera_angles(&self) -> [f32; 2] {
        if self.studio.flying() {
            return [self.studio.freecam.yaw, self.studio.freecam.pitch];
        }
        let (yaw, pitch) = self
            .posed_rotation
            .unwrap_or((self.view.y_rot, self.view.x_rot));
        [yaw, pitch]
    }
    /// `DisplayRenderer.getBlockLightLevel` and `getSkyLightLevel`: the
    /// brightness override, else the light at the entity.
    fn display_light(
        world: &horizon_client::world::World,
        d: &TextDisplayData,
        position: glam::DVec3,
    ) -> u32 {
        if d.brightness == -1 {
            let world_light = world.light(
                position.x.floor() as i32,
                position.y.floor() as i32,
                position.z.floor() as i32,
            );
            horizon_client::block_entity_render::vertex_light(world_light)
        } else {
            ((d.brightness as u32 >> 20 & 15) * 16) | (((d.brightness as u32 >> 4 & 15) * 16) << 8)
        }
    }
    /// `Display.shouldRenderAtSqrDistance` and, when width and height are set,
    /// `EntityRenderer.shouldRender` with `Display.getInterpolatedBoundingBox`
    /// inflated by 0.5. Width or height 0 is `noCulling`: distance only.
    fn display_in_view(
        &self,
        camera: glam::DVec3,
        origin: glam::DVec3,
        data: &TextDisplayData,
        view_scale: f64,
    ) -> bool {
        (self.display_sight(camera, origin, data, view_scale)).is_some_and(|s| s.camera)
    }

    /// `display_in_view`, and whether the ray scene's entity layer reaches the display
    /// (`entity_sight`).
    fn display_sight(
        &self,
        camera: glam::DVec3,
        origin: glam::DVec3,
        data: &TextDisplayData,
        view_scale: f64,
    ) -> Option<super::entity_culling::Sight> {
        let range = f64::from(data.view_range) * 64.0 * view_scale;
        if text_display::no_culling(data.width, data.height) {
            let near = (origin - camera).length_squared() < range * range;
            return near.then_some(super::entity_culling::Sight {
                camera: true,
                rays: false,
            });
        }
        let (lo, hi) = text_display::culling_box(origin, data.width, data.height);
        self.entity_sight(camera, origin, range, lo, hi)
    }

    /// `DisplayRenderer.BlockDisplayRenderer` and `ItemDisplayRenderer`: the
    /// block model or the item under the display's transformation, lit like
    /// any entity and never tinted by a hurt overlay.
    pub(super) fn block_item_display_geometry(
        &mut self,
        camera: glam::DVec3,
        partial: f64,
        out: &mut Vec<Vertex>,
    ) {
        let angles = self.display_camera_angles();
        let scale = self.view_scale();
        let mut displays = std::mem::take(&mut self.text_displays);
        for shows in [Shows::Block, Shows::Item] {
            let kind = if shows == Shows::Block {
                "minecraft:block_display"
            } else {
                "minecraft:item_display"
            };
            self.mark_entity(out.len(), kind);
            for (id, display) in displays.iter_mut().filter(|(_, d)| d.shows == shows) {
                display.last_progress = display.progress(partial as f32);
                let d = display.shown.blend(&display.from, display.last_progress);
                let position = display.previous.lerp(display.position, partial);
                // An item display out of view has nothing of the ray scene's entity layer.
                let sight = self.display_sight(camera, position, &display.data, scale);
                let Some(seen) = sight.filter(|s| s.camera || display.block.is_some()) else {
                    continue;
                };
                let rotation = std::array::from_fn(|i| {
                    display.old_rotation[i]
                        + angle(display.rotation[i] - display.old_rotation[i]) * partial as f32
                });
                let matrix = glam::Mat4::from_translation((position - camera).as_vec3())
                    * d.matrix(rotation, angles);
                if !matrix.is_finite() {
                    continue;
                }
                let light = Self::display_light(&self.world, &d, position);
                let start = out.len();
                if let Some(state) = display.block {
                    // BlockModelResolver.update: model seed 42.
                    self.block_model_vertices(state, 42, matrix, light, true, out);
                    // CompositeBlockModel.update: the special model of a chest,
                    // head, banner and the like comes on top of the block model.
                    if self
                        .res
                        .facts()
                        .get(state)
                        .name
                        .strip_prefix("minecraft:")
                        .is_some_and(has_special_model)
                    {
                        self.special_block_model(
                            state,
                            matrix,
                            super::minecarts::special_light(light),
                            out,
                        );
                    }
                    if seen.camera {
                        self.lit_entity(start..out.len());
                    } else {
                        self.ray_only(out, start);
                    }
                } else if let Some(stack) = &display.item {
                    let context = match display.item_display {
                        1 => DisplayContext::ThirdPersonLeftHand,
                        2 => DisplayContext::ThirdPersonRightHand,
                        3 => DisplayContext::FirstPersonLeftHand,
                        4 => DisplayContext::FirstPersonRightHand,
                        5 => DisplayContext::Head,
                        6 => DisplayContext::Gui,
                        7 => DisplayContext::Ground,
                        8 => DisplayContext::Fixed,
                        9 => DisplayContext::OnShelf,
                        _ => DisplayContext::None,
                    };
                    // updateForNonLiving: seeded by the entity id.
                    let state = self.resolve_item(stack, context, None, *id);
                    let pose = matrix * glam::Mat4::from_rotation_y(std::f32::consts::PI);
                    let item_start = out.len();
                    self.mark_material(item_start, &stack.item, EntityKind::Item);
                    self.submit_item_world(&state, pose, light, out);
                    self.lit_item(item_start..out.len(), self.posed_vertices());
                }
                // The outline color comes from the latest metadata, outside the interpolated pose.
                if seen.camera
                    && start != out.len()
                    && let Some(rgb) =
                        self.display_outline(*id as u32, kind, display.data.glow_color)
                {
                    self.mark_outline(&out[start..], rgb);
                }
            }
        }
        self.mark_entity(out.len(), "");
        self.text_displays = displays;
    }
    /// `TextDisplayRenderer.submitInner` uses zero for the text outline color.
    pub(super) fn text_display_geometry(
        &mut self,
        camera: glam::DVec3,
        partial: f64,
        normal: &mut Vec<Vertex>,
        see_through: &mut Vec<Vertex>,
    ) {
        self.text_display_vertices = 0;
        self.mark_translucent_entity(normal.len(), "minecraft:text_display");
        let angles = self.display_camera_angles();
        let scale = self.view_scale();
        let background = self.settings.text_background(0.25);
        let mut displays = std::mem::take(&mut self.text_displays);
        for display in displays.values_mut().filter(|d| d.shows == Shows::Text) {
            display.last_progress = display.progress(partial as f32);
            let d = display.shown.blend(&display.from, display.last_progress);
            let position = display.previous.lerp(display.position, partial);
            if d.text.is_empty() || !self.display_in_view(camera, position, &display.data, scale) {
                // Out of view: its glyphs stay cached for when it comes back.
                continue;
            }
            let cached = display.lines.take();
            let rotation = std::array::from_fn(|i| {
                display.old_rotation[i]
                    + angle(display.rotation[i] - display.old_rotation[i]) * partial as f32
            });
            let mut cached = cached
                .filter(|c| {
                    c.matches(
                        &d,
                        background,
                        self.gui.atlas.font.epoch(),
                        self.gui.atlas.revision,
                    )
                })
                .unwrap_or_else(|| CachedQuads::new(&self.gui.atlas, &d, background));
            // A visited display keeps its geometry even when its transformed
            // bounds miss the frustum; rebuilding just to reject it costs more.
            self.map_patches.append(&mut cached.batch.patches);
            let cached = display.lines.insert(cached);
            let matrix = glam::Mat4::from_translation((position - camera).as_vec3())
                * d.matrix(rotation, angles)
                * cached.lines.pose();
            if !matrix.is_finite() {
                continue;
            }
            if text_display::no_culling(display.data.width, display.data.height) {
                let (lo, hi) = cached.transformed_bounds(matrix);
                if cached.batch.vertices.is_empty()
                    || self
                        .view_frustum
                        .as_ref()
                        .is_some_and(|v| !v.intersects(lo, hi))
                {
                    continue;
                }
            }
            let batch = &cached.batch;
            let light = Self::display_light(&self.world, &d, position);
            // Font.DisplayMode: SEE_THROUGH over everything, else POLYGON_OFFSET.
            let through = d.flags & 2 != 0;
            let (out, layer) = if through {
                (&mut *see_through, 2)
            } else {
                (&mut *normal, TEXT_POLYGON_OFFSET_OVERLAY)
            };
            for quad in batch.vertices.as_chunks::<6>().0 {
                for i in text_display::CORNERS {
                    let v = quad[i];
                    let point =
                        matrix.transform_point3(glam::Vec3::new(v.pos[0], v.pos[1], v.depth));
                    out.push(v.world_text_vertex(point.to_array(), layer, light));
                }
            }
            self.text_display_vertices += batch.vertices.len() / 6 * 4;
        }
        self.text_displays = displays;
    }
}

/// Whether vanilla's built-in block models give this block a special model,
/// drawn by its block-entity renderer.
pub(super) fn has_special_model(block: &str) -> bool {
    matches!(
        block,
        "bell"
            | "conduit"
            | "decorated_pot"
            | "enchanting_table"
            | "end_gateway"
            | "end_portal"
            | "chest"
            | "trapped_chest"
            | "ender_chest"
            | "shulker_box"
    ) || block.ends_with("_banner")
        || block.ends_with("_shulker_box")
        || block.ends_with("_skull")
        || (block.ends_with("_head") && block != "piston_head")
        || block.contains("copper_chest")
        || block.contains("copper_golem_statue")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn culled_display_keeps_quads_across_frame_rollover() {
        let atlas = horizon_client::hud::HudAtlas::boot();
        let mut display = RemoteTextDisplay::new(Shows::Text, [0.0, 0.0, 5.0], 0.0);
        let d = TextDisplayData {
            text: std::sync::Arc::new(horizon_client::text::Text::literal("Culled")),
            ..Default::default()
        };
        let cache = CachedQuads::new(&atlas, &d, 0);
        let allocation = cache.batch.vertices.as_ptr();
        display.lines = Some(cache);
        for _ in 0..2 {
            let cached = display
                .lines
                .take()
                .filter(|c| c.matches(&d, 0, atlas.font.epoch(), atlas.revision))
                .unwrap_or_else(|| panic!("culled display rebuilt its glyphs"));
            let cached = display.lines.insert(cached);
            let matrix = glam::Mat4::from_translation(glam::Vec3::Z * 5.0) * cached.lines.pose();
            let (lo, _) = cached.transformed_bounds(matrix);
            assert!(lo.z > 0.0, "the display is behind the camera");
            assert_eq!(cached.batch.vertices.as_ptr(), allocation);
        }
    }

    #[test]
    fn cached_text_quads_match_fresh_and_invalidate() {
        let atlas = horizon_client::hud::HudAtlas::boot();
        let mut d = TextDisplayData {
            text: std::sync::Arc::new(horizon_client::text::Text::literal("Hologram")),
            ..Default::default()
        };
        let cache = CachedQuads::new(&atlas, &d, 0);
        let mut fresh = horizon_client::hud::HudBatch::scratch([1, 1]);
        text_display::draw(&mut fresh, &atlas, &d, &cache.lines, 0);
        let vertices = |b: &horizon_client::hud::HudBatch| {
            b.vertices
                .iter()
                .map(|v| (v.pos, v.uv, v.color, v.depth))
                .collect::<Vec<_>>()
        };
        assert_eq!(vertices(&cache.batch), vertices(&fresh));
        let matches = |d: &TextDisplayData| cache.matches(d, 0, atlas.font.epoch(), atlas.revision);
        assert!(matches(&d));
        for change in 0..7 {
            let mut changed = d.clone();
            match change {
                0 => {
                    changed.text =
                        std::sync::Arc::new(horizon_client::text::Text::literal("Changed"))
                }
                1 => changed.text = std::sync::Arc::new((*d.text).clone().bold()),
                2 => changed.opacity = 40,
                3 => changed.background = 0,
                4 => changed.flags = 1,
                5 => changed.flags = 2,
                _ => changed.line_width = 10,
            }
            assert!(!matches(&changed));
        }
        assert!(!cache.matches(&d, 1, atlas.font.epoch(), atlas.revision));
        assert!(!cache.matches(&d, 0, atlas.font.epoch() + 1, atlas.revision));
        assert!(!cache.matches(&d, 0, atlas.font.epoch(), atlas.revision + 1));
        d.text = std::sync::Arc::new(horizon_client::text::Text::legacy("§kSecret"));
        let cache = CachedQuads::new(&atlas, &d, 0);
        assert!(!cache.matches(&d, 0, atlas.font.epoch(), atlas.revision));
        // A plugin hologram sends `§k` inside a literal JSON string: the font
        // resolves it, so its glyphs still change every frame.
        d.text = std::sync::Arc::new(horizon_client::text::Text::literal("§kSecret"));
        let cache = CachedQuads::new(&atlas, &d, 0);
        assert!(!cache.matches(&d, 0, atlas.font.epoch(), atlas.revision));
    }

    #[test]
    fn transformed_text_bounds_reach_into_view_but_not_from_behind() {
        let atlas = horizon_client::hud::HudAtlas::boot();
        let d = TextDisplayData {
            text: std::sync::Arc::new(horizon_client::text::Text::literal("Wide hologram")),
            ..Default::default()
        };
        let cache = CachedQuads::new(&atlas, &d, 0);
        // A 90-degree camera looking down -Z has side planes x +/- z,
        // y +/- z, and the near plane z = -0.05.
        let visible = |matrix| {
            let (lo, hi) = cache.transformed_bounds(matrix);
            hi.x >= lo.z && lo.x <= -lo.z && hi.y >= lo.z && lo.y <= -lo.z && lo.z <= -0.05
        };
        let pose = |x, z, scale| {
            glam::Mat4::from_translation(glam::Vec3::new(x, 0.0, z))
                * glam::Mat4::from_scale(glam::Vec3::splat(scale))
                * cache.lines.pose()
        };
        assert!(visible(pose(6.0, -5.0, 20.0)));
        assert!(!visible(pose(100.0, -5.0, 1.0)));
        assert!(!visible(pose(0.0, 5.0, 1.0)));
    }

    #[test]
    fn metadata_and_position_interpolation_keep_their_separate_clocks() {
        let mut d = RemoteTextDisplay::new(Shows::Text, [0.0; 3], 0.0);
        d.tick();
        d.metadata(&[
            (8, 1, Value::Int(0)),
            (9, 1, Value::Int(4)),
            (10, 1, Value::Int(2)),
            (11, 0, Value::Floats(vec![4.0, 0.0, 0.0])),
        ]);
        d.tick();
        assert_eq!(d.shown.blend(&d.from, d.progress(0.5)).translation[0], 0.5);
        d.move_to([2.0, 0.0, 0.0], Some((90.0, 0.0)));
        d.tick();
        assert_eq!(d.position.x, 1.0);
        assert_eq!(d.rotation[0], 45.0);
        d.tick();
        assert_eq!(d.position.x, 2.0);
        assert_eq!(d.shown.blend(&d.from, d.progress(0.0)).translation[0], 2.0);
    }

    #[test]
    #[ignore = "daily"]
    fn handle_teleport_keeps_display_easing() {
        use crate::game::{commands::OtherEntity, native_entity_refs::tests::with_game};
        use horizon_core::geometry::Vec3;
        use horizon_core::nbt::{Compound, Tag};

        with_game(|game| {
            game.others.push(OtherEntity {
                attachment_lifetime: Default::default(),
                knot_check: None,
                eye: None,
                join: Default::default(),
                item_transformation: None,
                interaction: None,
                id: 12,
                kind: "minecraft:text_display".into(),
                position: Vec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
            });
            let mut tag = Compound::new();
            tag.insert("teleport_duration".into(), Tag::Int(4));
            game.persist.raw.insert(12, Tag::Compound(tag));
            let entity = game.entity(12).unwrap();
            assert!(entity.teleport_to(game, [8.0, 0.0, 0.0], None));
            let metadata =
                horizon_client::text_display::display_data(&game.persist.raw[&12], false);
            let mut client = RemoteTextDisplay::new(Shows::Text, [0.0; 3], 0.0);
            client.metadata(&metadata);
            client.move_to(entity.position(game).unwrap(), None);
            client.tick();
            assert_eq!(client.position.x, 2.0);
            for _ in 0..3 {
                client.tick();
            }
            assert_eq!(client.position.x, 8.0);
        });
    }

    /// A display riding a vehicle sits where the vehicle seats it each tick,
    /// moving from the last tick's seat, and a teleport sent meanwhile does
    /// not drag it off the seat.
    #[test]
    fn a_ridden_display_moves_from_seat_to_seat() {
        let mut d = RemoteTextDisplay::new(Shows::Text, [0.0, 64.0, 0.0], 0.0);
        d.metadata(&[(10, 1, Value::Int(3))]);
        d.move_to([9.0, 64.0, 9.0], None);
        let seat = glam::DVec3::new(0.0, 65.8, 0.0);
        d.ride(seat);
        assert_eq!(d.position, seat);
        d.tick();
        assert_eq!((d.previous, d.position), (seat, seat));
        let next = glam::DVec3::new(1.0, 65.8, 0.0);
        d.ride(next);
        assert_eq!((d.previous, d.position), (seat, next));
    }

    /// `DisplayRenderer.extractRenderState` reads `entityRenderDispatcher.camera`'s
    /// `yRot` and `xRot`, not the local player's own look: while spectating another
    /// entity, turning the player with the mouse must not rotate billboarded
    /// displays, and camera-pose / freecam overrides must orient them too.
    #[test]
    #[ignore = "daily"]
    fn billboard_displays_follow_active_camera_not_player_look() {
        use crate::game::{
            native_entity_refs::tests::with_client_game, native_lifecycle::NativeLifecycle,
        };
        use horizon_client::{level_loading::Reason, motion::PlayerMotion};
        use horizon_core::geometry::Vec3;
        use horizon_protocol::{
            connection::Pipe,
            packets::play::{self, Clientbound as C, PositionPath, SpawnInfo},
        };

        with_client_game(|game| {
            game.native_lifecycle = NativeLifecycle::default();
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "DisplayCameraTest").unwrap();
            let spawn = SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 0,
                game_type: 3,
                previous_game_type: None,
                debug: false,
                flat: true,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            };
            game.enter_remote_dimension(&spawn, false, Reason::Other);
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.yaw = 0.0;
            game.pitch = 0.0;

            let entity_types = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap();
            let item_display = entity_types.id("minecraft:item_display").unwrap();
            let text_display = entity_types.id("minecraft:text_display").unwrap();

            // Camera entity at (0, 64, 0) facing yaw=90, pitch=-15.
            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 21,
                uuid: 21,
                kind: item_display,
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            game.handle_packet(C::EntityPositionSync(play::EntityPositionSync {
                id: 21,
                path: PositionPath::Linear([0.0, 64.0, 0.0]),
                yaw: 90.0,
                pitch: -15.0,
                on_ground: false,
            }))
            .unwrap();

            // Center-billboard text display riding the camera 4 blocks ahead in camera space.
            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 22,
                uuid: 22,
                kind: text_display,
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            game.handle_packet(C::SetPassengers(play::SetPassengers {
                vehicle: 21,
                passengers: vec![22],
            }))
            .unwrap();
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 22,
                values: vec![
                    (11, 26, Value::Floats(vec![0.0, 0.0, -4.0])),
                    (15, 0, Value::Byte(3)), // BillboardConstraints::CENTER
                    (
                        23,
                        5,
                        Value::Text(horizon_core::nbt::Tag::String("Credits".into())),
                    ),
                    (27, 0, Value::Byte(2)), // SEE_THROUGH
                ],
            }))
            .unwrap();
            game.handle_packet(C::SetCamera(play::SetCamera { camera_id: 21 }))
                .unwrap();

            game.tick_text_displays();
            game.position_riders();

            let (camera, yaw, pitch) = game.camera_view(1.0).unwrap();
            assert_eq!((yaw, pitch), (90.0, -15.0));
            game.posed_rotation = Some((yaw, pitch));

            let centroid = |game: &mut Game<'_>| -> glam::Vec3 {
                let mut normal = Vec::new();
                let mut see_through = Vec::new();
                game.text_display_geometry(camera, 1.0, &mut normal, &mut see_through);
                assert!(!see_through.is_empty(), "text display produced no geometry");
                let sum = see_through.iter().fold(glam::Vec3::ZERO, |acc, v| {
                    acc + glam::Vec3::from_array(v.pos)
                });
                sum / see_through.len() as f32
            };

            // Forward for (yaw=90, pitch=-15) is (-cos 15, +sin 15, 0).
            let expected_forward = glam::Vec3::new(
                -15.0_f32.to_radians().cos(),
                15.0_f32.to_radians().sin(),
                0.0,
            );
            let before_turn = centroid(game);
            assert!(
                (before_turn.dot(expected_forward) - 4.0).abs() < 0.25 && before_turn.z.abs() < 0.5,
                "display should sit 4 blocks ahead of the spectated camera, got {before_turn:?}"
            );

            // Moving the mouse still turns the local player, but must not move the display.
            game.turn_player(400.0, 120.0);
            assert!(
                game.yaw.abs() > 1.0 && game.pitch.abs() > 1.0,
                "mouse look turns the local player while spectating"
            );
            let after_turn = centroid(game);
            assert_eq!(
                after_turn, before_turn,
                "turning the player while spectating must not rotate billboarded displays"
            );

            // A mod camera_pose override also orients display billboards.
            game.posed_rotation = Some((180.0, 0.0));
            let posed = centroid(game);
            assert!(
                (posed.z + 4.0).abs() < 0.25 && posed.x.abs() < 0.5,
                "display should sit 4 blocks along -Z for posed yaw 180, got {posed:?}"
            );

            // Studio freecam takes precedence over player and posed angles.
            game.studio.freecam.active = true;
            game.studio.freecam.yaw = -90.0;
            game.studio.freecam.pitch = 0.0;
            let freecam = centroid(game);
            assert!(
                (freecam.x - 4.0).abs() < 0.25 && freecam.z.abs() < 0.5,
                "display should sit 4 blocks along +X for freecam yaw -90, got {freecam:?}"
            );
        });
    }
}
