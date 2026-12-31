//! Server text displays: metadata, interpolation, billboard transforms and world text.
use super::{Game, dragon::wrap64};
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

/// The block or item a display was last sent.
#[derive(Default)]
struct Sent {
    /// `BlockDisplay.DATA_BLOCK_STATE_ID`.
    block: Option<BlockStateId>,
    /// `ItemDisplay.DATA_ITEM_STACK_ID` and `DATA_ITEM_DISPLAY_ID`.
    item: Option<ItemStack>,
    item_display: u8,
}

pub(super) struct RemoteTextDisplay {
    pub data: TextDisplayData,
    shows: Shows,
    sent: Sent,
    /// What a frame draws: `Display.updateRenderSubState` takes it from `sent` in the tick that
    /// takes the transformation in (`shown`).
    block: Option<BlockStateId>,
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
    /// Whether `Display.renderState` is set: `DisplayRenderer.submit` draws nothing before the
    /// first tick that took metadata in.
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
    /// When the level took it in, among the displays: `ClientLevel.entitiesForRendering`
    /// keeps entities in the order they were added (`EntityLookup`'s linked map), and that is
    /// the order they draw in.
    spawned: u64,
}

/// The order displays were added in (`RemoteTextDisplay::spawned`).
static SPAWNED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `displays` that pass `keep` in the order the level took them in, as vanilla draws its
/// entities. A server's GUI made of displays draws a translucent card over the panel spawned
/// before it; in the map's own order, which changes as displays come and go, the card could
/// draw first and hide the panel behind it from the depth test.
fn in_spawn_order(
    displays: &mut std::collections::HashMap<i32, RemoteTextDisplay>,
    keep: impl Fn(&RemoteTextDisplay) -> bool,
) -> Vec<(&i32, &mut RemoteTextDisplay)> {
    let mut order: Vec<_> = displays.iter_mut().filter(|(_, d)| keep(d)).collect();
    order.sort_unstable_by_key(|(_, d)| d.spawned);
    order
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
            sent: Default::default(),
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
            dirty: false,
            start_dirty: false,
            duration_dirty: false,
            initialized: false,
            last_progress: 0.0,
            lines: None,
            vehicle: None,
            custom_name: None,
            spawned: SPAWNED.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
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
    /// `DisplayRenderer` uses `Entity.getYRot(partial)` and `getXRot(partial)`. Only yaw wraps.
    fn render_rotation(&self, partial: f32) -> [f32; 2] {
        let view = self.camera_view();
        [view.view_y_rot(partial), view.view_x_rot(partial)]
    }
    /// Where a passenger of this display sits, this tick and the last
    /// (`Display`'s box is 0 by 0, so its passenger attachment is its feet).
    pub(super) fn seat(&self) -> (glam::DVec3, glam::DVec3) {
        (self.position, self.previous)
    }
    /// `Entity.positionRider` through `setPos`: where its vehicle seats it this
    /// tick. The previous position stays the last tick's, so it moves smoothly
    /// with the vehicle; a teleport's position no longer applies. Its turn does:
    /// `ClientLevel.tickPassenger` runs the rider's `InterpolationHandler` as any
    /// other entity's (`Entity.commonTick`), before `rideTick` seats it.
    pub(super) fn ride(&mut self, at: glam::DVec3) {
        self.position = at;
        self.target = at;
    }
    pub(super) fn position(&self) -> glam::DVec3 {
        self.position
    }
    /// The pose of this tick, not of the frame between two.
    pub(super) fn tick_rotation(&self) -> [f32; 2] {
        self.rotation
    }
    /// The block or the item a frame draws.
    pub(super) fn drawn_content(&self) -> (Option<BlockStateId>, Option<&ItemStack>) {
        (self.block, self.item.as_ref())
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
                    self.sent.block = Some(BlockStateId(u32::try_from(*state).unwrap_or(0)));
                }
                (Shows::Item, 24, Value::Byte(context)) => self.sent.item_display = *context as u8,
                _ => {}
            }
        }
        if let Some(item) = item
            && self.shows == Shows::Item
        {
            self.sent.item = item;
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
            // `LinearInterpolationHandler.doInterpolate`.
            let alpha = 1.0 / f64::from(self.steps);
            self.position += (self.target - self.position) * alpha;
            let [yaw, pitch] = self.rotation.map(f64::from);
            let [to_yaw, to_pitch] = self.target_rotation.map(f64::from);
            self.turn(
                (yaw + alpha * wrap64(to_yaw - yaw)) as f32 % 360.0,
                (pitch + alpha * (to_pitch - pitch)) as f32,
            );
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
            self.block = self.sent.block;
            self.item.clone_from(&self.sent.item);
            self.item_display = self.sent.item_display;
            self.initialized = true;
        }
        self.dirty = false;
        self.start_dirty = false;
        self.duration_dirty = false;
    }
    /// `AbstractInterpolationHandler.interpolateTo`, over `teleport_duration` ticks. What the
    /// packet leaves out keeps its own target, and a target sent again does not start over.
    fn move_to(&mut self, position: Option<[f64; 3]>, rotation: Option<(f32, f32)>) {
        let moving = self.steps > 0;
        let (at, turned) = if moving {
            (self.target, self.target_rotation)
        } else {
            (self.position, self.rotation)
        };
        let target = position.map_or(at, glam::DVec3::from);
        let target_rotation = rotation.map_or(turned, <[f32; 2]>::from);
        let steps = self.data.teleport_duration;
        if steps != 0 && moving && (target, target_rotation) == (at, turned) {
            return;
        }
        self.target = target;
        self.target_rotation = target_rotation;
        self.steps = steps;
        if steps == 0 {
            self.position = target;
            self.previous = target;
            self.turn(target_rotation[0], target_rotation[1]);
            self.old_rotation = self.rotation;
        }
    }
    /// `Entity.setYRot` and `setXRot`, which keeps a pitch within a quarter turn of level.
    fn turn(&mut self, yaw: f32, pitch: f32) {
        if yaw.is_finite() {
            self.rotation[0] = yaw;
        }
        if pitch.is_finite() {
            self.rotation[1] = (pitch % 360.0).clamp(-90.0, 90.0);
        }
    }
}

impl Game<'_> {
    pub(super) fn move_remote_text_display(
        &mut self,
        id: i32,
        position: Option<[f64; 3]>,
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
    /// third-person front mirroring, a bed's view and a mod's camera pose
    /// rather than the local player's own look.
    fn display_camera_angles(&self) -> [f32; 2] {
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
        // Asked while the displays are still in place, for a mod that reads them.
        let looks = if Self::item_looks_change() {
            self.display_item_looks(camera, partial, scale)
        } else {
            Default::default()
        };
        let mut displays = std::mem::take(&mut self.text_displays);
        let renderer = &self.pack.item_renderer;
        let mut items = horizon_client::item_render::ItemDisplayFrame::new(
            renderer,
            &self.gui.atlas.sprites,
            std::mem::take(&mut self.entity_draw.display_items),
        );
        let lights = horizon_client::block_entity_render::diffuse_lights(self.nether_lighting());
        for shows in [Shows::Block, Shows::Item] {
            let (kind, span) = if shows == Shows::Block {
                ("minecraft:block_display", "eg_block_displays")
            } else {
                ("minecraft:item_display", "eg_item_displays")
            };
            let _span = horizon_client::spans::guard(span);
            self.mark_entity(out.len(), kind);
            for (id, display) in
                in_spawn_order(&mut displays, |d| d.shows == shows && d.initialized)
            {
                display.last_progress = display.progress(partial as f32);
                let d = display.shown.blend(&display.from, display.last_progress);
                let position = display.previous.lerp(display.position, partial);
                // An item display out of view has nothing of the ray scene's entity layer.
                let sight = self.display_sight(camera, position, &display.data, scale);
                let Some(seen) = sight.filter(|s| s.camera || display.block.is_some()) else {
                    continue;
                };
                let rotation = display.render_rotation(partial as f32);
                let matrix = glam::Mat4::from_translation((position - camera).as_vec3())
                    * d.matrix(rotation, angles);
                if !matrix.is_finite() {
                    continue;
                }
                let light = Self::display_light(&self.world, &d, position);
                // The outline color comes from the latest metadata, outside the interpolated pose.
                let outline = || {
                    seen.camera
                        .then(|| self.display_outline(*id as u32, kind, display.data.glow_color))
                        .flatten()
                };
                if !self.mod_entity_pre(camera, out, || {
                    super::native_thing_draw::Thing::new(
                        *id as u32,
                        kind,
                        partial as f32,
                        display.previous,
                        display.position,
                    )
                    .turned(Some(display.old_rotation), display.rotation)
                    .aged(display.age as f32)
                    .lit(light)
                    .seen(seen.camera)
                    .outlined(outline())
                }) {
                    continue;
                }
                let start = out.len();
                if let Some(state) = display.block {
                    // BlockModelResolver.update: model seed 42.
                    if self.block_model_vertices(state, 42, matrix, light, true, out) {
                        // `BlockModelRenderState.setupModel`: a model with a translucent face is
                        // drawn whole from the translucent item sheet, after every opaque entity.
                        for vertex in &mut out[start..] {
                            vertex.layer |= horizon_client::gfx::TRANSLUCENT_ITEM_OVERLAY;
                        }
                    }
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
                    let pose = matrix * glam::Mat4::from_rotation_y(std::f32::consts::PI);
                    let item_start = out.len();
                    self.mark_material(item_start, &stack.item, EntityKind::Item);
                    let drawn = looks
                        .get(id)
                        .map_or_else(|| self.drawn_stack(stack), std::borrow::Cow::Borrowed);
                    if let Some((model, hdr)) = self.static_item_for_draw(&drawn, context) {
                        let mut sink = self.item_world_sink(hdr, light, lights, out);
                        items.submit(model, &self.item_host(), pose, &mut sink);
                    } else {
                        // updateForNonLiving: seed a dynamic model by the entity id.
                        let state = self.resolve_drawn_into(
                            &drawn,
                            context,
                            None,
                            *id,
                            horizon_client::cit::Hand::Main,
                            Vec::new(),
                        );
                        self.submit_item_world(&state, pose, light, out);
                    }
                    self.lit_item(item_start..out.len(), self.posed_vertices());
                }
                if start != out.len()
                    && let Some(rgb) = outline()
                {
                    self.mark_outline(&out[start..], rgb);
                }
                self.mod_entity_post(camera, out);
            }
        }
        self.entity_draw.display_items = items.finish();
        self.mark_entity(out.len(), "");
        self.text_displays = displays;
    }
    /// The `drawn_text` answers that differ, for the text displays [`Self::text_display_geometry`]
    /// is about to draw.
    fn replaced_display_texts(
        &self,
        camera: glam::DVec3,
        partial: f64,
        scale: f64,
    ) -> std::collections::HashMap<i32, std::sync::Arc<horizon_client::text::Text>> {
        let mut replaced = std::collections::HashMap::new();
        for (&id, display) in &self.text_displays {
            if display.shows != Shows::Text {
                continue;
            }
            let progress = display.progress(partial as f32);
            let shown = display.shown.blend(&display.from, progress).text;
            let position = display.previous.lerp(display.position, partial);
            if shown.is_empty() || !self.display_in_view(camera, position, &display.data, scale) {
                continue;
            }
            // Legacy `§` codes reach the mods as styles, as in the Tab list and sidebar.
            let input = shown.resolved();
            let mut text = (*input).clone();
            self.drawn_text(mod_api::DrawnTextKind::TextDisplay, &mut text);
            if text != *input {
                replaced.insert(id, std::sync::Arc::new(text));
            }
        }
        replaced
    }
    /// What the mods' item looks answer for the item displays on screen.
    fn display_item_looks(
        &self,
        camera: glam::DVec3,
        partial: f64,
        scale: f64,
    ) -> std::collections::HashMap<i32, horizon_client::items::ItemStack> {
        let mut looks = std::collections::HashMap::new();
        for (&id, display) in &self.text_displays {
            let Some(stack) = display
                .item
                .as_ref()
                .filter(|_| display.shows == Shows::Item)
            else {
                continue;
            };
            let position = display.previous.lerp(display.position, partial);
            let sight = self.display_sight(camera, position, &display.data, scale);
            if sight.is_some_and(|s| s.camera) {
                looks.insert(id, self.drawn_stack(stack).into_owned());
            }
        }
        looks
    }
    /// `TextDisplayRenderer.submitInner` uses zero for the text outline color.
    pub(super) fn text_display_geometry(
        &mut self,
        camera: glam::DVec3,
        partial: f64,
        normal: &mut Vec<Vertex>,
        see_through: &mut Vec<Vertex>,
    ) {
        let _span = horizon_client::spans::guard("eg_text_displays");
        self.text_display_vertices = 0;
        self.mark_translucent_entity(normal.len(), "minecraft:text_display");
        let angles = self.display_camera_angles();
        let scale = self.view_scale();
        let background = self.settings.text_background(0.25);
        // Asked while the displays are still in place, for a mod that reads them.
        let replaced = mod_api::__private::listened(mod_api::HookId::DrawnText)
            .then(|| self.replaced_display_texts(camera, partial, scale));
        let mut displays = std::mem::take(&mut self.text_displays);
        // Drawn after every opaque line (`CachedQuads::blended_and_solid`): a background a pack's
        // shader spreads over the screen must not hide the texts of the displays after it.
        // Backgrounds write depth, so the nearer of two must come last whichever was added first:
        // `RenderTypes.textPolygonOffset` has `sortOnUpload`.
        let mut blended = Vec::new();
        for (id, display) in in_spawn_order(&mut displays, |d| d.shows == Shows::Text) {
            display.last_progress = display.progress(partial as f32);
            let mut d = display.shown.blend(&display.from, display.last_progress);
            let position = display.previous.lerp(display.position, partial);
            if d.text.is_empty() || !self.display_in_view(camera, position, &display.data, scale) {
                // Out of view: its glyphs stay cached for when it comes back.
                continue;
            }
            if let Some(text) = replaced.as_ref().and_then(|r| r.get(id)) {
                d.text = text.clone();
                if d.text.is_empty() {
                    continue;
                }
            }
            let rotation = display.render_rotation(partial as f32);
            let cached = match &mut display.lines {
                Some(cached) => {
                    cached.refresh(&self.gui.atlas, &d, background);
                    cached
                }
                empty @ None => empty.insert(CachedQuads::new(&self.gui.atlas, &d, background)),
            };
            // A visited display keeps its geometry even when its transformed
            // bounds miss the frustum; rebuilding just to reject it costs more.
            self.map_patches.append(&mut cached.batch.patches);
            let matrix = glam::Mat4::from_translation((position - camera).as_vec3())
                * d.matrix(rotation, angles)
                * cached.lines.pose();
            if !matrix.is_finite() {
                continue;
            }
            if cached.batch.vertices.is_empty() {
                continue;
            }
            // Vanilla never frustum-tests a display without a culling box. Testing the glyphs'
            // transformed bounds is Horizon's shortcut, true only while they draw where they
            // are: a pack's `core/text` may move them anywhere (GameUI puts its menus at
            // y = -200000 and its vertex shader pins them to the screen).
            if text_display::no_culling(display.data.width, display.data.height)
                && !self.gui.atlas.text_shaders.has_world()
            {
                let (lo, hi) = cached.transformed_bounds(matrix);
                if self
                    .view_frustum
                    .as_ref()
                    .is_some_and(|v| !v.intersects(lo, hi))
                {
                    continue;
                }
            }
            let light = Self::display_light(&self.world, &d, position);
            if !self.mod_entity_pre(camera, normal, || {
                super::native_thing_draw::Thing::new(
                    *id as u32,
                    "minecraft:text_display",
                    partial as f32,
                    display.previous,
                    display.position,
                )
                .turned(Some(display.old_rotation), display.rotation)
                .aged(display.age as f32)
                .lit(light)
            }) {
                continue;
            }
            // Font.DisplayMode: SEE_THROUGH over everything, else POLYGON_OFFSET.
            let through = d.flags & 2 != 0;
            let layer = if through {
                2
            } else {
                TEXT_POLYGON_OFFSET_OVERLAY
            };
            let put = |vertices: &[horizon_client::hud::HudVertex], out: &mut Vec<Vertex>| {
                for quad in vertices.as_chunks::<6>().0 {
                    for i in text_display::CORNERS {
                        let v = quad[i];
                        let point =
                            matrix.transform_point3(glam::Vec3::new(v.pos[0], v.pos[1], v.depth));
                        out.push(v.world_text_vertex(point.to_array(), layer, light));
                    }
                }
            };
            let (blends, solid) = cached.blended_and_solid();
            if through {
                put(blends, see_through);
                put(solid, see_through);
            } else {
                put(blends, &mut blended);
                put(solid, normal);
            }
            self.text_display_vertices += cached.batch.vertices.len() / 6 * 4;
            self.mod_entity_post(camera, normal);
        }
        horizon_client::gfx::append_far_to_near(normal, &blended);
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
    /// Displays draw in the order the level took them in, whatever order the map keeps.
    #[test]
    fn displays_draw_in_the_order_they_were_added() {
        use super::{RemoteTextDisplay, Shows, in_spawn_order};
        let ids = [56664, 56665, 56644, 56645, 56674, 7, 90000, 3];
        let mut displays = std::collections::HashMap::new();
        for id in ids {
            let shows = if id % 2 == 0 {
                Shows::Text
            } else {
                Shows::Item
            };
            displays.insert(id, RemoteTextDisplay::new(shows, [0.0; 3], 0.0));
        }
        let all: Vec<i32> = in_spawn_order(&mut displays, |_| true)
            .into_iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(all, ids);
        let text: Vec<i32> = in_spawn_order(&mut displays, |d| d.shows == Shows::Text)
            .into_iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(text, [56664, 56644, 56674, 90000]);
        // An entity added again under its id is the newest.
        displays.insert(56644, RemoteTextDisplay::new(Shows::Text, [0.0; 3], 0.0));
        let last = in_spawn_order(&mut displays, |_| true)
            .last()
            .map(|(id, _)| **id);
        assert_eq!(last, Some(56644));
    }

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
            let cached = display.lines.as_mut().unwrap();
            cached.refresh(&atlas, &d, 0);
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
    fn fading_text_repaints_and_changes_draw_order_with_opacity() {
        let atlas = horizon_client::hud::HudAtlas::boot();
        let mut d = TextDisplayData {
            text: std::sync::Arc::new(horizon_client::text::Text::literal("Shop")),
            ..Default::default()
        };
        let mut cache = CachedQuads::new(&atlas, &d, 0);
        let solid = cache.blended_and_solid().1;
        assert!(!solid.is_empty());
        let count = cache.batch.vertices.len();
        d.opacity = 70;
        cache.refresh(&atlas, &d, 0);
        let (blended, solid) = cache.blended_and_solid();
        assert_eq!(blended.len(), count);
        assert!(solid.is_empty());
        assert_eq!(blended.last().unwrap().color >> 24, 70);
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
    fn a_display_pitches_through_level_between_ticks() {
        let mut d = RemoteTextDisplay::new(Shows::Item, [0.0; 3], 350.0);
        d.move_to(None, Some((350.0, -90.0)));
        d.metadata(&[(10, 1, Value::Int(1))]);
        d.move_to(None, Some((10.0, 90.0)));
        d.tick();
        assert_eq!(d.render_rotation(0.5), [360.0, 0.0]);
        assert_eq!(d.render_rotation(1.0), [10.0, 90.0]);
    }

    #[test]
    fn metadata_and_position_interpolation_keep_their_separate_clocks() {
        let mut d = RemoteTextDisplay::new(Shows::Text, [0.0; 3], 0.0);
        d.metadata(&[(11, 0, Value::Floats(vec![0.0; 3]))]);
        d.tick();
        d.metadata(&[
            (8, 1, Value::Int(0)),
            (9, 1, Value::Int(4)),
            (10, 1, Value::Int(2)),
            (11, 0, Value::Floats(vec![4.0, 0.0, 0.0])),
        ]);
        d.tick();
        assert_eq!(d.shown.blend(&d.from, d.progress(0.5)).translation[0], 0.5);
        d.move_to(Some([2.0, 0.0, 0.0]), Some((90.0, 0.0)));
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
            client.move_to(entity.position(game), None);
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
        d.move_to(Some([9.0, 64.0, 9.0]), None);
        let seat = glam::DVec3::new(0.0, 65.8, 0.0);
        d.ride(seat);
        assert_eq!(d.position, seat);
        d.tick();
        assert_eq!((d.previous, d.position), (seat, seat));
        let next = glam::DVec3::new(1.0, 65.8, 0.0);
        d.ride(next);
        assert_eq!((d.previous, d.position), (seat, next));
    }

    /// The turn a rider is sent is eased over its `teleport_duration` like any other display's:
    /// only its position is the vehicle's.
    #[test]
    fn a_ridden_display_keeps_turning() {
        let seat = glam::DVec3::new(0.0, 65.8, 0.0);
        let mut d = RemoteTextDisplay::new(Shows::Item, seat.to_array(), 0.0);
        d.metadata(&[(10, 1, Value::Int(4))]);
        d.move_to(None, Some((40.0, 0.0)));
        for yaw in [10.0, 20.0, 30.0, 40.0, 40.0] {
            d.tick();
            d.ride(seat);
            assert_eq!((d.rotation[0], d.position), (yaw, seat));
        }
    }

    /// A server may send the same target every tick: the move still ends on time. A pitch past
    /// straight up stops there.
    #[test]
    fn a_target_sent_again_does_not_start_over() {
        let mut d = RemoteTextDisplay::new(Shows::Item, [0.0; 3], 0.0);
        d.metadata(&[(10, 1, Value::Int(4))]);
        for (x, pitch) in [(1.0, 30.0), (2.0, 60.0), (3.0, 90.0), (4.0, 90.0)] {
            d.move_to(Some([4.0, 0.0, 0.0]), Some((0.0, 120.0)));
            d.tick();
            assert_eq!((d.position.x, d.rotation[1]), (x, pitch));
        }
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
                game_type: 3,
                previous_game_type: None,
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
                head_yaw: 90.0,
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
        });
    }

    /// `BlockModelRenderState.setupModel`: a stained glass display is drawn with the translucent
    /// items, after the opaque display behind it, whichever was added first.
    #[test]
    #[ignore = "daily"]
    fn a_glass_block_display_does_not_hide_the_one_behind_it() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            for (id, name) in [
                (1, "minecraft:blue_stained_glass"),
                (2, "minecraft:gold_block"),
            ] {
                let state = game.pack.assets.registry.default_state(name).unwrap();
                let mut d = RemoteTextDisplay::new(Shows::Block, [0.0, 64.0, -2.0], 0.0);
                let block = [(23, 14, Value::Id(state.0 as i32))];
                d.metadata(&block);
                d.show(&block, None);
                d.tick();
                game.text_displays.insert(id, d);
            }
            let mut out = Vec::new();
            game.block_item_display_geometry(glam::DVec3::new(0.0, 64.0, 0.0), 1.0, &mut out);
            let overlays: Vec<u32> = out.iter().step_by(4).map(|v| v.layer & 0xffff).collect();
            let glass = horizon_client::gfx::TRANSLUCENT_ITEM_OVERLAY;
            assert_eq!(overlays, [[glass; 6], [0; 6]].concat());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_display_redraws_obfuscated_glyphs_without_accumulating_earlier_frames() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let mut display = RemoteTextDisplay::new(Shows::Text, [0.0, 0.0, -5.0], 0.0);
            display.data.text =
                std::sync::Arc::new(horizon_client::text::Text::literal("Shop\n§k0123456789"));
            display.dirty = true;
            display.tick();
            game.text_displays.insert(1, display);
            let mut draw = |seed| {
                game.gui.atlas.font.reseed(seed);
                let mut out = Vec::new();
                game.text_display_geometry(glam::DVec3::ZERO, 1.0, &mut out, &mut Vec::new());
                out.into_iter().map(|v| (v.pos, v.uv)).collect::<Vec<_>>()
            };
            let first = draw(12);
            assert_ne!(draw(34), first);
            assert_eq!(draw(12), first);
        });
    }

    /// A mod's `drawn_text` answer is what a text display is wrapped and drawn from, while the
    /// display keeps the server's text.
    #[test]
    #[ignore = "daily"]
    fn a_mod_replaces_a_text_display_s_text_only_as_drawn() {
        use crate::game::native_entity_refs::tests::with_client_game;
        use mod_api::{ClientHost, DrawnTextEvent, DrawnTextKind, Hooks, ModEntry};

        struct Longer;

        #[mod_api::__subscriptions]
        impl Hooks for Longer {
            fn drawn_text(&self, _: &dyn ClientHost, event: &mut DrawnTextEvent<'_>) {
                assert_eq!(event.kind, DrawnTextKind::TextDisplay);
                *event.text = mod_api::Text::literal("A far longer stand-in");
            }
        }

        struct Recorder(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

        #[mod_api::__subscriptions]
        impl Hooks for Recorder {
            fn drawn_text(&self, _: &dyn ClientHost, event: &mut DrawnTextEvent<'_>) {
                self.0.lock().unwrap().push(format!("{:?}", event.text));
            }
        }

        with_client_game(|game| {
            let mut display = RemoteTextDisplay::new(Shows::Text, [0.0, 0.0, -5.0], 0.0);
            display.metadata(&[(
                23,
                5,
                Value::Text(horizon_core::nbt::Tag::String("Zed".into())),
            )]);
            display.tick();
            game.text_displays.insert(1, display);
            let width = |game: &mut Game<'_>| {
                let (mut normal, mut through) = (Vec::new(), Vec::new());
                game.text_display_geometry(glam::DVec3::ZERO, 1.0, &mut normal, &mut through);
                let display = &game.text_displays[&1];
                assert_eq!(display.shown.text.plain(), "Zed");
                let width = display.lines.as_ref().unwrap().lines.width;
                (width, normal.len() + through.len())
            };
            let stock = width(game);
            let mods = vec![ModEntry::new("longer", Box::new(Longer))].into();
            let replaced = mod_platform::testing::with_mods(mods, || width(game));
            assert!(replaced.0 > stock.0 * 3.0, "{replaced:?} against {stock:?}");
            assert!(replaced.1 > stock.1, "{replaced:?} against {stock:?}");
            assert_eq!(width(game), stock);

            // A component's `§` codes reach the mods as styles, and an answer left alone
            // replaces nothing.
            let legacy = horizon_core::nbt::Tag::compound([(
                "text",
                horizon_core::nbt::Tag::String("§cZed".into()),
            )]);
            let display = game.text_displays.get_mut(&1).unwrap();
            display.metadata(&[(23, 5, Value::Text(legacy))]);
            display.tick();
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mods = vec![ModEntry::new("recorder", Box::new(Recorder(seen.clone())))].into();
            mod_platform::testing::with_mods(mods, || {
                let scale = game.view_scale();
                let replaced = game.replaced_display_texts(glam::DVec3::ZERO, 1.0, scale);
                assert!(replaced.is_empty());
            });
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(
                seen[0].contains("Zed") && !seen[0].contains('§'),
                "{}",
                seen[0]
            );
        });
    }
}
