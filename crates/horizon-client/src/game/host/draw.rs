//! The game's side of the `draw` area (`horizon-mod-api/src/host/draw.rs`).
use crate::game::{
    Game,
    api_values::TryIntoEngine,
    native_scene::{SceneBlocks, SceneFrame},
};
use mod_api::{prelude::*, *};

#[path = "draw/controls.rs"]
mod controls;

/// [`DrawContext`] on the game's `crate::hud::HudBatch`: one per hook call.
pub(crate) struct GameDrawContext<'a, 'g> {
    pub(crate) game: &'a Game<'g>,
    pub(crate) surface: &'a mut crate::hud::HudBatch,
    /// The call's open clips (`push_clip`), closed when the call returns.
    clips: crate::game::gui_clips::GuiClips,
    translations: [[f32; 2]; 9],
    translation_depth: usize,
}
impl<'a, 'g> GameDrawContext<'a, 'g> {
    pub(crate) fn new(game: &'a Game<'g>, surface: &'a mut crate::hud::HudBatch) -> Self {
        Self {
            game,
            surface,
            clips: Default::default(),
            translations: [[0.0; 2]; 9],
            translation_depth: 0,
        }
    }

    fn translated_at(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [dx, dy] = self.translation();
        [x + dx, y + dy]
    }

    fn translated_rect(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let [x, y] = self.translated_at([x, y]);
        [x, y, w, h]
    }

    fn translated_corners(&self, [x0, y0, x1, y1]: [f32; 4]) -> [f32; 4] {
        let [dx, dy] = self.translation();
        [x0 + dx, y0 + dy, x1 + dx, y1 + dy]
    }

    fn translated_entity_view(&self, mut view: GuiEntityView) -> GuiEntityView {
        view.rect = self.translated_corners(view.rect);
        if let GuiEntityLook::At(at) = view.look {
            view.look = GuiEntityLook::At(self.translated_at(at));
        }
        view
    }
}
impl Drop for GameDrawContext<'_, '_> {
    fn drop(&mut self) {
        self.clips.close_all(self.surface);
    }
}
impl DrawContext for GameDrawContext<'_, '_> {
    fn size(&self) -> [f32; 2] {
        self.game.native_size(&*self.surface)
    }
    fn item_model(&mut self, item: ItemKey, model: &str, at: [f32; 2], size: f32) -> bool {
        let Some(item) = mod_api::__private::item_key_id(item) else {
            return false;
        };
        let at = self.translated_at(at);
        self.game
            .native_item_model(&mut *self.surface, item, model, at, size)
    }
    fn quad(&mut self, points: [[f32; 2]; 4], argb: u32) {
        let points = points.map(|point| self.translated_at(point));
        self.game.native_quad(&mut *self.surface, points, argb)
    }
    fn fill(&mut self, rect: [f32; 4], argb: u32) {
        let rect = self.translated_rect(rect);
        self.game.native_fill(&mut *self.surface, rect, argb)
    }
    fn fill_gradient(&mut self, rect: [f32; 4], top: u32, bottom: u32) {
        let rect = self.translated_rect(rect);
        self.game
            .native_fill_gradient(&mut *self.surface, rect, top, bottom)
    }
    fn triangles(&mut self, triangles: &[[GuiVertex; 3]]) {
        let translation = self.translation();
        self.game
            .native_triangles(&mut *self.surface, triangles, translation)
    }
    fn sprite_triangles(&mut self, name: &str, triangles: &[[GuiTexturedVertex; 3]]) -> bool {
        let translation = self.translation();
        self.game
            .native_sprite_triangles(&mut *self.surface, name, triangles, translation)
    }
    fn sprite(&mut self, name: &str, src: [f32; 4], dst: [f32; 4], tint: Option<u32>) -> bool {
        let dst = self.translated_rect(dst);
        self.game
            .native_sprite(&mut *self.surface, name, src, dst, tint)
    }
    fn sprite_quad(
        &mut self,
        name: &str,
        corners: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        tint: Option<u32>,
    ) -> bool {
        let translation = self.translation();
        self.game
            .native_sprite_quad(&mut *self.surface, name, corners, uv, tint, translation)
    }
    fn item(&mut self, item: ItemKey, at: [f32; 2], size: f32) -> bool {
        let Some(item) = mod_api::__private::item_key_id(item) else {
            return false;
        };
        let at = self.translated_at(at);
        self.game.native_item(&mut *self.surface, item, at, size)
    }
    fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
        let at = self.translated_at(at);
        self.game
            .native_text(&mut *self.surface, text, at, argb, shadow)
    }
    fn text_scaled(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool, scale: f32) {
        let at = self.translated_at(at);
        self.game
            .native_text_scaled(&mut *self.surface, text, at, argb, shadow, scale)
    }
    fn item_stack(&mut self, stack: &ItemStack, at: [f32; 2], size: f32) -> bool {
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return false;
        };
        let at = self.translated_at(at);
        self.game
            .native_item_stack(&mut *self.surface, &stack, at, size)
    }
    fn gui_paint(&mut self, draws: &[GuiDraw]) -> Result<(), mod_api::text::TextFormError> {
        self.gui_paint_checked(draws).map_err(|err| match err {
            GuiPaintError::Text(text) => text,
            _ => mod_api::text::TextFormError::Malformed,
        })
    }
    fn gui_paint_checked(&mut self, draws: &[GuiDraw]) -> Result<(), GuiPaintError> {
        let engine = checked_gui_paint_draws(draws)?;
        let translation = self.translation();
        self.game
            .native_gui_paint(&mut *self.surface, &engine, translation);
        Ok(())
    }
    fn gui_nine_slice(&mut self, sprite: &str, rect: [f32; 4], color: u32) {
        let rect = self.translated_rect(rect);
        self.game
            .native_gui_nine_slice(&mut *self.surface, sprite, rect, color)
    }
    fn gui_tooltip(
        &mut self,
        lines: &[Text],
        at: [f32; 2],
    ) -> Result<(), mod_api::text::TextFormError> {
        let lines = lines.try_into_engine(&())?;
        let at = self.translated_at(at);
        self.game.native_gui_tooltip(&mut *self.surface, &lines, at);
        Ok(())
    }
    fn text_width(&self, text: &str) -> f32 {
        self.game.native_text_width(&*self.surface, text)
    }
    fn fluid(&mut self, fluid: &str, at: [f32; 2], size: f32) {
        let at = self.translated_at(at);
        self.game.native_fluid(&mut *self.surface, fluid, at, size)
    }
    fn draw_scene(
        &mut self,
        rect: [f32; 4],
        scene: &mod_api::Scene,
        view: SceneView,
    ) -> Result<(), mod_api::SceneError> {
        let blocks = crate::game::api_values::aggregates::scene_blocks(&scene.blocks)?;
        let rect = self.translated_corners(rect);
        self.game.native_draw_scene(
            &mut *self.surface,
            &SceneBlocks::stationary(&blocks),
            scene,
            SceneFrame::new(rect, view),
        )
    }
    fn draw_scene_with_quads(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
        quads: &[SceneTexturedQuad],
    ) -> Result<(), SceneWithQuadsError> {
        if !self.game.native_window() {
            return Err(SceneWithQuadsError::Scene(SceneError::Unavailable));
        }
        let rect = self.translated_corners(rect);
        let frame = SceneFrame::new(rect, view).with_textured_quads(&self.game.gui.atlas, quads)?;
        let blocks = crate::game::api_values::aggregates::scene_blocks(&scene.blocks)
            .map_err(SceneWithQuadsError::Scene)?;
        self.game
            .native_draw_scene(
                &mut *self.surface,
                &SceneBlocks::stationary(&blocks),
                scene,
                frame,
            )
            .map_err(SceneWithQuadsError::Scene)
    }
    fn draw_scene_with_sections(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
        sections: &[SceneSection],
    ) -> Result<(), SceneSectionError> {
        if sections.is_empty() {
            return self.draw_scene(rect, scene, view).map_err(Into::into);
        }
        let cells = crate::game::api_values::aggregates::scene_blocks(&scene.blocks)?;
        let blocks = SceneBlocks::posed(&cells, sections)?;
        self.game.native_draw_scene(
            &mut *self.surface,
            &blocks,
            scene,
            SceneFrame::new(rect, view),
        )?;
        Ok(())
    }
    fn draw_scene_with_overlays(
        &mut self,
        rect: [f32; 4],
        scene: &mod_api::Scene,
        view: SceneView,
        overlays: &[SceneOverlay],
    ) -> Result<(), SceneOverlayError> {
        if !self.game.native_window() {
            return Err(SceneError::Unavailable.into());
        }
        let rect = self.translated_corners(rect);
        let frame = SceneFrame::new(rect, view).with_overlays(overlays)?;
        let blocks = crate::game::api_values::aggregates::scene_blocks(&scene.blocks)?;
        self.game.native_draw_scene(
            &mut *self.surface,
            &SceneBlocks::stationary(&blocks),
            scene,
            frame,
        )?;
        Ok(())
    }
    fn push_clip(&mut self, rect: [f32; 4]) -> Result<(), GuiClipRefusal> {
        let rect = self.translated_rect(rect);
        self.clips.push(self.surface, rect)
    }
    fn request_cursor(&mut self, shape: CursorShape) {
        use horizon_client::widgets::{Cursor, request_cursor};
        request_cursor(match shape {
            CursorShape::Ibeam => Cursor::Ibeam,
            CursorShape::Crosshair => Cursor::Crosshair,
            CursorShape::PointingHand => Cursor::PointingHand,
            CursorShape::ResizeNs => Cursor::ResizeNs,
            CursorShape::ResizeEw => Cursor::ResizeEw,
            CursorShape::ResizeAll => Cursor::ResizeAll,
            CursorShape::NotAllowed => Cursor::NotAllowed,
            _ => Cursor::Arrow,
        });
    }
    fn pop_clip(&mut self) -> Result<(), GuiClipRefusal> {
        self.clips.pop(self.surface)
    }
    fn entity(&mut self, entity: &GuiEntity, view: GuiEntityView) -> Result<(), GuiEntityError> {
        let view = self.translated_entity_view(view);
        self.game
            .native_draw_entity(&mut *self.surface, entity, view)
    }
    fn player_skin(
        &mut self,
        texture: &Identifier,
        model: PlayerModel,
        view: GuiEntityView,
    ) -> Result<(), GuiPlayerSkinError> {
        let view = self.translated_entity_view(view);
        self.game
            .native_draw_player_skin(&mut *self.surface, texture, model, view)
    }
    fn player_profile(
        &mut self,
        profile: &GuiPlayerProfile,
        view: GuiEntityView,
    ) -> Result<(), GuiPlayerProfileError> {
        let view = self.translated_entity_view(view);
        self.game
            .native_draw_player_profile(&mut *self.surface, profile, view)
    }
    fn player_skin_equipped(
        &mut self,
        texture: &Identifier,
        model: PlayerModel,
        equipment: &PlayerPreviewEquipment,
        view: GuiEntityView,
    ) -> Result<(), PlayerEquippedPreviewError> {
        let view = self.translated_entity_view(view);
        self.game.native_draw_player_skin_equipped(
            &mut *self.surface,
            texture,
            model,
            equipment,
            view,
        )
    }
    fn player_profile_equipped(
        &mut self,
        profile: &GuiPlayerProfile,
        equipment: &PlayerPreviewEquipment,
        view: GuiEntityView,
    ) -> Result<(), PlayerEquippedPreviewError> {
        let view = self.translated_entity_view(view);
        self.game
            .native_draw_player_profile_equipped(&mut *self.surface, profile, equipment, view)
    }
    fn draw_menu_background(&mut self, rect: [f32; 4], in_world: bool) {
        let rect = self.translated_rect(rect);
        self.game
            .native_draw_menu_background(&mut *self.surface, rect, in_world)
    }
    fn blur_behind(&mut self) {
        self.game.native_blur_behind(&mut *self.surface)
    }
    fn blur_region(&mut self, rect: [f32; 4], corner_radius: f32, strength: Option<f32>) -> bool {
        let rect = self.translated_rect(rect);
        self.game
            .native_blur_region(&mut *self.surface, rect, corner_radius, strength)
    }
    fn tiled_sprite(&mut self, sprite: &str, rect: [f32; 4], size: f32, argb: u32) -> bool {
        let rect = self.translated_rect(rect);
        self.game
            .native_tiled_sprite(&mut *self.surface, sprite, rect, size, argb)
    }
    fn gui_draw_item_with(&mut self, stack: &ItemStack, at: [f32; 2], text: Option<&str>) {
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return;
        };
        let at = self.translated_at(at);
        self.game
            .native_gui_draw_item_with(&mut *self.surface, &stack, at, text)
    }
    fn gui_draw_item_tinted(
        &mut self,
        stack: &ItemStack,
        at: [f32; 2],
        text: Option<&str>,
        argb: u32,
    ) {
        if argb >> 24 == 0 {
            return;
        }
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return;
        };
        let at = self.translated_at(at);
        self.game
            .native_gui_draw_item_tinted(&mut *self.surface, &stack, at, text, argb)
    }
    fn widget_button(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
    ) -> Result<(), mod_api::text::TextFormError> {
        self.widget_button_with_sprites(rect, label, active, highlighted, None)
    }
    fn widget_button_with_sprites(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
        sprites: Option<&ButtonSprites>,
    ) -> Result<(), mod_api::text::TextFormError> {
        self.button(rect, label, active, highlighted, sprites, None)
    }
    fn widget_text_field(&mut self, field: &TextFieldView) -> TextFieldLayout {
        self.field(field, None)
    }
    fn widget_button_with_state(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        sprites: Option<&ButtonSprites>,
        state: WidgetState,
    ) -> Result<(), mod_api::text::TextFormError> {
        self.button(
            rect,
            label,
            state.active,
            state.active && (state.hovered || state.focused),
            sprites,
            Some(state),
        )
    }
    fn widget_text_field_with_state(
        &mut self,
        field: &TextFieldView,
        state: WidgetState,
    ) -> TextFieldLayout {
        self.field(field, Some(state))
    }
    fn widget_label(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        layout: LabelLayout,
        argb: u32,
    ) -> Result<(), mod_api::text::TextFormError> {
        self.label(
            self.translated_rect(rect),
            &label.try_into_engine(&())?,
            layout,
            argb,
        );
        Ok(())
    }
    fn widget_control(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        next: Option<&Text>,
        face: WidgetFace,
        state: WidgetState,
    ) -> Result<(), mod_api::text::TextFormError> {
        let label = label.try_into_engine(&())?;
        let next = next.map(|text| text.try_into_engine(&())).transpose()?;
        self.control(
            self.translated_rect(rect),
            &label,
            next.as_ref(),
            face,
            state,
        );
        Ok(())
    }

    fn push_translation(&mut self) -> bool {
        let translation = self.translation();
        let Some(next) = self.translations.get_mut(self.translation_depth + 1) else {
            return false;
        };
        *next = translation;
        self.translation_depth += 1;
        true
    }
    fn translate(&mut self, by: [f32; 2]) -> bool {
        let translated = self.translated_at(by);
        if !translated.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.translations[self.translation_depth] = translated;
        true
    }
    fn translation(&self) -> [f32; 2] {
        self.translations[self.translation_depth]
    }
    fn pop_translation(&mut self) -> bool {
        let Some(previous) = self.translation_depth.checked_sub(1) else {
            return false;
        };
        self.translation_depth = previous;
        true
    }
    fn game_time_delta_ticks(&self) -> f32 {
        self.game.clock.game_time_delta_ticks()
    }
    fn hotbar_origin(&self) -> Option<[f32; 2]> {
        self.surface.stock_hotbar_origin
    }
    fn gui_draw_item_decorations_with(
        &mut self,
        stack: &ItemStack,
        at: [f32; 2],
        text: Option<&str>,
    ) {
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return;
        };
        let at = self.translated_at(at);
        self.game
            .native_gui_draw_item_decorations_with(&mut *self.surface, &stack, at, text)
    }
    fn input_glyph(&mut self, glyph: &InputGlyph, at: [f32; 2], argb: u32) -> bool {
        self.game
            .native_input_glyph_draw(&mut *self.surface, glyph, at, argb)
    }
    fn focus_target(&mut self, rect: [f32; 4], kind: FocusKind) -> bool {
        use horizon_client::widgets::{self, Kind};
        let [dx, _] = self.translation();
        let rect = self.translated_rect(rect);
        let kind = match kind {
            FocusKind::Slider { value, track } => FocusKind::Slider {
                value,
                track: [track[0] + dx, track[1]],
            },
            other => other,
        };
        let Some(kind) = mod_api::__private::game::checked_focus_target(rect, kind) else {
            return false;
        };
        let [x, y, w, h] = rect;
        if !self.clips.contains([x + w / 2.0, y + h / 2.0]) {
            return false;
        }
        let kind = match kind {
            FocusKind::Slider { value, track } => Kind::Slider { value, track },
            FocusKind::Row => Kind::Row,
            FocusKind::Tab { selected } => Kind::Tab(selected),
            _ => return false,
        };
        let before = widgets::targets_mark();
        widgets::target_as(rect, kind);
        widgets::targets_mark() > before
    }
    fn scroll_area(&mut self, rect: [f32; 4], amount: f32, max: f32) -> bool {
        let rect = self.translated_rect(rect);
        let Some(amount) = mod_api::__private::game::checked_scroll_area(rect, amount, max) else {
            return false;
        };
        let [x, y, w, h] = rect;
        if !self.clips.contains([x + w / 2.0, y + h / 2.0]) {
            return false;
        }
        horizon_client::widgets::try_scroll_area(rect, amount, max)
    }
}
/// [`BlockEntityDrawContext`] on the game's `crate::game::native_block_entity_draw::BlockEntityDraw`.
pub(crate) struct GameBlockEntityDrawContext<'a, 'g> {
    pub(crate) game: &'a Game<'g>,
    pub(crate) surface: &'a mut crate::game::native_block_entity_draw::BlockEntityDraw,
}
impl<'a, 'g> GameBlockEntityDrawContext<'a, 'g> {
    pub(crate) fn new(
        game: &'a Game<'g>,
        surface: &'a mut crate::game::native_block_entity_draw::BlockEntityDraw,
    ) -> Self {
        Self { game, surface }
    }
}
impl BlockEntityDrawContext for GameBlockEntityDrawContext<'_, '_> {
    fn push(&mut self) {
        self.game.native_draw_push(&mut *self.surface)
    }
    fn pop(&mut self) {
        self.game.native_draw_pop(&mut *self.surface)
    }
    fn translate(&mut self, by: [f32; 3]) {
        self.game.native_draw_translate(&mut *self.surface, by)
    }
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        self.game
            .native_draw_rotate_about(&mut *self.surface, axis, degrees, pivot)
    }
    fn scale(&mut self, by: [f32; 3]) {
        self.game.native_draw_scale(&mut *self.surface, by)
    }
    fn keep(&mut self) {
        self.game.native_draw_keep(&mut *self.surface)
    }
    fn partial(&self) -> f32 {
        self.game.native_draw_partial(&*self.surface)
    }
    fn draw_living(
        &mut self,
        entity: &mod_api::GuiEntity,
        pose: Option<mod_api::LivingPose>,
    ) -> Result<(), mod_api::LivingDrawError> {
        self.game
            .native_draw_living(&mut *self.surface, entity, pose)
    }
    fn entity_transform(&self) -> Option<mod_api::EntityTransform> {
        self.game.native_draw_entity_transform(&*self.surface)
    }
    fn game_time(&self) -> i64 {
        self.game.native_draw_game_time(&*self.surface)
    }
    fn animation_time(&self) -> f64 {
        self.game.native_draw_animation_time(&*self.surface)
    }
    fn light(&self) -> u32 {
        self.game.native_draw_light(&*self.surface)
    }
    fn set_light(&mut self, light: u32) {
        self.game.native_draw_set_light(&mut *self.surface, light)
    }
    fn set_glint(&mut self, glint: bool) {
        self.game.native_draw_set_glint(&mut *self.surface, glint)
    }
    fn set_shade(&mut self, shade: bool) {
        self.game.native_draw_set_shade(&mut *self.surface, shade)
    }
    fn unlit(&mut self, on: bool) {
        self.game.native_draw_unlit(&mut *self.surface, on)
    }
    fn model_frame(&mut self) -> bool {
        self.game.native_draw_model_frame(&mut *self.surface)
    }
    fn shade_hand(
        &mut self,
        pipeline: RenderPipelineRef,
    ) -> Result<(), mod_api::RenderPipelineError> {
        self.game
            .native_draw_shade_hand(&mut *self.surface, pipeline)
    }
    fn quad(&mut self, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], tint: u32) -> bool {
        self.game
            .native_draw_quad(&mut *self.surface, sprite, corners, uv, tint)
    }
    fn textured_quad(
        &mut self,
        render_type: RenderTypeRef,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        tint: u32,
    ) -> bool {
        self.game
            .native_draw_textured_quad(&mut *self.surface, render_type, corners, uv, tint)
    }
    fn cube(
        &mut self,
        from: [f32; 3],
        to: [f32; 3],
        faces: [Option<CubeFace<'_>>; 6],
        tint: u32,
    ) -> bool {
        self.game
            .native_draw_cube(&mut *self.surface, from, to, faces, tint)
    }
    fn block(&mut self, block: BlockKey, properties: &[(&str, &str)]) -> bool {
        let Some(block) = mod_api::__private::block_key_id(block) else {
            return false;
        };
        self.game
            .native_draw_block(&mut *self.surface, block, properties)
    }
    fn block_entity(&mut self, state: BlockState, entity: &SceneBlockEntity) -> bool {
        self.game
            .native_draw_block_entity(&mut *self.surface, state, entity)
    }
    fn item(
        &mut self,
        stack: &ItemStack,
        display: ItemDisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
    ) -> bool {
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return false;
        };
        let Ok(display) = display.try_into_engine(self.game.items()) else {
            return false;
        };
        self.game
            .native_draw_item(&mut *self.surface, &stack, display, owner_yaw, seed)
    }
    fn item_tinted(
        &mut self,
        stack: &ItemStack,
        display: ItemDisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
        argb: u32,
    ) -> bool {
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return false;
        };
        let Ok(display) = display.try_into_engine(self.game.items()) else {
            return false;
        };
        self.game.native_draw_item_tinted(
            &mut *self.surface,
            &stack,
            display,
            owner_yaw,
            seed,
            argb,
        )
    }
    fn spin(&mut self, axis: [f32; 3], pivot: [f32; 3], degrees_per_tick: f32, phase: f32) {
        self.game
            .native_draw_spin(&mut *self.surface, axis, pivot, degrees_per_tick, phase)
    }
    fn still(&mut self) {
        self.game.native_draw_still(&mut *self.surface)
    }
    fn model(&mut self, model: ModelRef, tint: u32) -> Result<(), ModelError> {
        self.game.native_draw_model(&mut *self.surface, model, tint)
    }
    fn text(
        &mut self,
        text: &Text,
        at: [f32; 2],
        color: u32,
        glowing: bool,
        outline: Option<u32>,
    ) -> Result<f32, mod_api::text::TextFormError> {
        let text = text.try_into_engine(&())?;
        Ok(self
            .game
            .native_draw_text(&mut *self.surface, &text, at, color, glowing, outline))
    }
    fn terrain_model(
        &mut self,
        model: ModelRef,
        options: TerrainModelOptions<'_>,
    ) -> Result<(), TerrainModelError> {
        self.terrain_model_colored(model, options, u32::MAX)
    }
    fn terrain_model_colored(
        &mut self,
        model: ModelRef,
        options: TerrainModelOptions<'_>,
        color: u32,
    ) -> Result<(), TerrainModelError> {
        self.game
            .native_draw_terrain_model(&mut *self.surface, model, options, color)
    }
    fn text_width(&self, text: &Text) -> Result<f32, mod_api::text::TextFormError> {
        let text = text.try_into_engine(&())?;
        Ok(self.game.native_draw_text_width(&*self.surface, &text))
    }
    fn model_part(&mut self, part: &ModelPart, sprite: &str, tint: u32) -> bool {
        self.model_part_with_hurt_overlay(part, sprite, tint, false)
    }
    fn model_part_with_hurt_overlay(
        &mut self,
        part: &ModelPart,
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        self.game
            .native_draw_model_part(&mut *self.surface, part, sprite, tint, hurt)
    }
    fn kept_model(
        &mut self,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
    ) -> bool {
        self.kept_model_with_hurt_overlay(model, parts, sprite, tint, false)
    }
    fn kept_model_with_hurt_overlay(
        &mut self,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        self.game
            .native_draw_kept_model(&mut *self.surface, model, parts, sprite, tint, hurt)
    }
    fn fluid_box(
        &mut self,
        stack: &FluidStack,
        bounds: [f32; 6],
        options: FluidBoxOptions,
    ) -> Result<(), FluidBoxError> {
        self.game
            .native_draw_fluid_box(&mut *self.surface, stack, bounds, options)
    }
}
/// [`CameraDrawContext`] on the game's `crate::screen_effects::CameraQuads`.
pub(crate) struct GameCameraDrawContext<'a, 'g> {
    pub(crate) game: &'a Game<'g>,
    pub(crate) surface: &'a mut crate::screen_effects::CameraQuads,
}
impl<'a, 'g> GameCameraDrawContext<'a, 'g> {
    pub(crate) fn new(
        game: &'a Game<'g>,
        surface: &'a mut crate::screen_effects::CameraQuads,
    ) -> Self {
        Self { game, surface }
    }
}
impl CameraDrawContext for GameCameraDrawContext<'_, '_> {
    fn quad(&mut self, corners: [[f32; 3]; 4], argb: u32) -> bool {
        self.game
            .native_camera_quad(&mut *self.surface, corners, argb)
    }
    fn sprite(&mut self, name: &str, corners: [[f32; 3]; 4], uv: [[f32; 2]; 4], argb: u32) -> bool {
        self.game
            .native_camera_sprite(&mut *self.surface, name, corners, uv, argb)
    }
}
/// [`WorldDrawContext`] on the game's `crate::world_geometry::WorldGeometry`.
pub(crate) struct GameWorldDrawContext<'a, 'g> {
    pub(crate) game: &'a Game<'g>,
    pub(crate) surface: &'a mut crate::world_geometry::WorldGeometry,
}
impl<'a, 'g> GameWorldDrawContext<'a, 'g> {
    pub(crate) fn new(
        game: &'a Game<'g>,
        surface: &'a mut crate::world_geometry::WorldGeometry,
    ) -> Self {
        Self { game, surface }
    }
}
impl WorldDrawContext for GameWorldDrawContext<'_, '_> {
    fn draw_instance_group(&mut self, group: InstanceGroupRef) -> Result<(), GroupError> {
        self.game.draw_instance_group(self.surface, group)
    }
    fn lines(&mut self, lines: &[WorldLine]) -> Result<(), DrawError> {
        self.game.native_world_draw_lines(&mut *self.surface, lines)
    }
    fn quads(&mut self, quads: &[WorldQuad]) -> Result<(), DrawError> {
        self.game.native_world_draw_quads(&mut *self.surface, quads)
    }
    fn beam(&mut self, beam: &WorldBeam) -> Result<(), DrawError> {
        self.game.native_world_draw_beam(&mut *self.surface, beam)
    }
    fn text(&mut self, text: &WorldText) -> Result<(), DrawError> {
        self.game.native_world_draw_text(&mut *self.surface, text)
    }
    fn prepared_text(
        &mut self,
        text: PreparedWorldTextRef,
        placement: &WorldTextPlacement,
    ) -> Result<(), PreparedWorldTextError> {
        self.game
            .native_world_draw_prepared_text(&mut *self.surface, text, placement)
    }
    fn pipeline_quads(
        &mut self,
        pipeline: RenderPipelineRef,
        quads: &[PipelineQuad],
    ) -> Result<(), PipelineDrawError> {
        self.game
            .native_world_draw_pipeline_quads(&mut *self.surface, pipeline, quads)
    }
    fn pipeline_screen(&mut self, pipeline: RenderPipelineRef) -> Result<(), PipelineDrawError> {
        self.game
            .native_world_draw_pipeline_screen(&mut *self.surface, pipeline)
    }
    fn write_pipeline_buffer(
        &mut self,
        pipeline: RenderPipelineRef,
        buffer: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<(), PipelineDrawError> {
        self.game.native_world_draw_write_pipeline_buffer(
            &mut *self.surface,
            pipeline,
            buffer,
            offset,
            bytes,
        )
    }
    fn usage(&self) -> WorldDrawUsage {
        self.game.native_world_draw_usage(&*self.surface)
    }
    fn draw_model_instances(
        &mut self,
        model: ModelRef,
        instances: &[ModelInstance],
    ) -> Result<(), InstanceError> {
        self.game
            .native_world_draw_model_instances(&mut *self.surface, model, instances)
    }
    fn draw_living(
        &mut self,
        entity: &mod_api::GuiEntity,
        placement: &mod_api::WorldLiving,
    ) -> Result<(), mod_api::LivingDrawError> {
        self.game
            .native_world_draw_living(&mut *self.surface, entity, placement)
    }
    fn set_pack_uniform(&mut self, name: &str, value: PackUniformValue) -> bool {
        self.game
            .native_world_draw_set_pack_uniform(&mut *self.surface, name, value)
    }
    fn pack_override_state(&self, pipeline: RenderPipelineRef) -> PackOverrideState {
        self.game.native_world_draw_pack_override_state(pipeline)
    }
}

fn checked_gui_paint_draws(
    draws: &[GuiDraw],
) -> Result<Vec<horizon_client::hud_layout::GuiDraw>, GuiPaintError> {
    let mut engine = Vec::with_capacity(draws.len());
    for draw in draws {
        if let GuiDraw::Texture { uv, tex, .. } = draw
            && (tex[0] == 0 || tex[1] == 0 || !uv[0].is_finite() || !uv[1].is_finite())
        {
            return Err(GuiPaintError::TextureSize);
        }
        engine.push(draw.try_into_engine(&())?);
    }
    Ok(engine)
}

#[cfg(test)]
mod gui_paint_texture_tests {
    use super::*;

    fn tex_draw(uv: [f32; 2], tex: [i32; 2]) -> GuiDraw {
        GuiDraw::Texture {
            id: Identifier::parse("mymod:textures/gui/panel.png").unwrap(),
            x: 0,
            y: 0,
            w: 16,
            h: 16,
            uv,
            src: [16, 16],
            tex,
            color: 0xFFFF_FFFF,
        }
    }

    #[test]
    fn texture_with_zero_tex_or_non_finite_uv_refuses_entire_buffer() {
        let fill = GuiDraw::Fill {
            x0: 0,
            y0: 0,
            x1: 4,
            y1: 4,
            color: 0xFFFF_FFFF,
        };
        for bad in [
            tex_draw([0.0, 0.0], [0, 16]),
            tex_draw([0.0, 0.0], [16, 0]),
            tex_draw([f32::NAN, 0.0], [16, 16]),
            tex_draw([0.0, f32::INFINITY], [16, 16]),
            tex_draw([f32::NEG_INFINITY, 0.0], [16, 16]),
        ] {
            assert_eq!(
                checked_gui_paint_draws(&[fill.clone(), bad]),
                Err(GuiPaintError::TextureSize)
            );
        }
        // Negative texture dimensions flip the axis and are valid.
        assert!(checked_gui_paint_draws(&[tex_draw([0.0, 0.0], [-16, -16])]).is_ok());
    }
}
