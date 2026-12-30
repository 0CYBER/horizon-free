//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The client host's methods of the `draw` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait DrawClientHost {
    /// Side: client.
    /// Fluid `fluid`'s name as the lang names it (`fluid_type.<mod>.<name>`, vanilla's by its block),
    /// else its path in words.
    #[access(ClientSetup)]
    fn fluid_name(&self, fluid: &str) -> String;
    /// Side: client.
    /// Entity model layer `layer` baked into its `ModelPart` tree, each part
    /// at its pose, as `EntityModelSet.bakeLayer` bakes it: one a native mod
    /// registered (`register_layer_definitions`), or vanilla's, by the name
    /// `entity-models.json` gives it (`minecraft:zombie#main`,
    /// `minecraft:player#main`). The tree is the caller's own copy: bake it
    /// once, as a renderer does, and set its parts' poses each frame. None
    /// for a layer neither has. A vanilla layer no mob has (a player's, a
    /// chest's) is read from the resources each call, so slow. API
    /// @API:model_layers@.
    #[access(ClientSetup)]
    fn bake_layer(&self, layer: &str) -> Option<ModelPart>;
    /// Side: client.
    /// The game keeps a copy of `part` (each part's pose at this moment, `visible`, `skip_draw`,
    /// faces and children) under `id`, owned by the calling mod, and answers a small handle that
    /// [`BlockEntityDrawContext::kept_model`] draws, with a pose for each part. So a mod sends
    /// its tree once, not in each draw (on wasm a tree crosses as JSON, many kilobytes). Keeping
    /// the same id again replaces the tree and answers the same handle. A handle is never given
    /// to another tree in the session. The model lasts until [`free_model`](Self::free_model) or
    /// the game's end: a resource reload, a new renderer, and leaving or joining a world keep it
    /// (it holds no texture; a draw names its sprite).
    ///
    /// Refused by name, with nothing kept, as [`KeptModelError`] lists: `NotOwned` for an id
    /// outside the mod's namespaces, in `minecraft`, or with no mod calling; `TooManyParts`
    /// past [`KEPT_MODEL_MAX_PARTS`]; `TooManyPolygons` past [`KEPT_MODEL_MAX_POLYGONS`];
    /// `NotFinite` for a pose or vertex number that is not finite; `OverBudget` past the mod's
    /// [`KEPT_MODEL_MOD_MODELS`] trees or [`KEPT_MODEL_MOD_POLYGONS`] faces. An engine without
    /// this call refuses a wasm mod that imports it, whole, when it loads. API @API:model_layers@.
    #[access(WorldOnly)]
    fn keep_model(
        &mut self,
        id: &Identifier,
        part: &ModelPart,
    ) -> Result<KeptModel, KeptModelError>;
    /// Side: client.
    /// [`keep_model`](Self::keep_model) for a tree given as a flat list, each part naming its
    /// parent by place in the list: a parent comes before its parts, and the first part is the
    /// only root. A `ModelPart` crosses to the game as JSON with a depth limit that about a
    /// dozen joints in a chain reach; a list has no depth limit but
    /// [`KEPT_MODEL_MAX_PARTS`] parts. [`KeptModelPart::from_tree`] makes one from a
    /// `ModelPart`. A [`PartOverride`]'s index is a part's place in `parts`, and parts under
    /// one parent draw in the list's order. It shares ids, handles and budgets with
    /// `keep_model`, so either replaces a model the other kept.
    ///
    /// Refused by name, with nothing kept, as [`KeptModelPartsError`] lists: `BadParent` for
    /// a list that is not one tree, and `Kept` with what `keep_model` would answer. An engine
    /// without this call refuses a wasm mod that imports it, whole, when it loads. API
    /// @API:model_layers@.
    #[access(WorldOnly)]
    fn keep_model_parts(
        &mut self,
        id: &Identifier,
        parts: &[KeptModelPart],
    ) -> Result<KeptModel, KeptModelPartsError>;
    /// Side: client.
    /// Frees the calling mod's kept model `id`: draws by its handle draw nothing from now on,
    /// and the handle never comes back. Refused, with nothing changed: `NotOwned` for an id
    /// outside the mod's namespaces or another mod's model, `Unknown` for an id that names no
    /// kept model. API @API:model_layers@.
    #[access(WorldOnly)]
    fn free_model(&mut self, id: &Identifier) -> Result<(), KeptModelError>;
    /// Side: client.
    /// The local player's first-person arm appearance: `(sprite, slim)`.
    /// Pass `sprite` directly to [`BlockEntityDrawContext::model_part`]; use
    /// `minecraft:player_slim#main` when `slim` is true, `minecraft:player#main`
    /// otherwise. Both hands use the same appearance.
    /// The sprite falls back to Steve when the player's skin is not in the atlas;
    /// that fallback does not change the arm width. `None` with no local player
    /// or if neither sprite is available. Read it when drawing, since a skin
    /// download or resource reload can change the answer.
    #[access(ClientSetup)]
    fn local_player_arm_skin(&self) -> Option<(&str, bool)>;
}
/// What the HUD, screen and tooltip hooks draw with, in GUI pixels: one per hook call.
pub trait DrawContext {
    /// The GUI's size in GUI pixels, width then height.
    fn size(&self) -> [f32; 2] {
        unimplemented!("DrawContext::size")
    }
    /// Item `item`'s icon drawn with model `model` (`minecraft:paper` as
    /// `mymod:wheel_icon`, an `item_model` of a content mod's), as `native_item`
    /// draws one; false for an unknown item.
    fn item_model(&mut self, item: ItemKey, model: &str, at: [f32; 2], size: f32) -> bool {
        unimplemented!("DrawContext::item_model")
    }
    /// A quad of corners `points` (in order round it) in GUI pixels, `argb`:
    /// a wedge, a slanted bar, what `native_fill`'s rectangles can't draw.
    fn quad(&mut self, points: [[f32; 2]; 4], argb: u32) {
        unimplemented!("DrawContext::quad")
    }
    /// A rectangle in GUI pixels, `argb` (0x78000000 is the extras' box).
    fn fill(&mut self, rect: [f32; 4], argb: u32) {
        unimplemented!("DrawContext::fill")
    }
    /// `GuiGraphics.fillGradient`: rectangle `rect` (`[x, y, w, h]` in GUI pixels, as
    /// [`fill`](Self::fill) takes it) blending from ARGB `top` at `y` to `bottom` at `y + h`.
    /// It follows the current pose and clip ([`push_clip`](Self::push_clip)) as `fill` does.
    /// Zero area, inversion on exactly one axis, or a non-finite coordinate draws nothing.
    /// With both `w` and `h` negative, bounds are sorted and colours flipped, keeping
    /// `top` at `y`, now the lower edge.
    fn fill_gradient(&mut self, rect: [f32; 4], top: u32, bottom: u32) {
        unimplemented!("DrawContext::fill_gradient")
    }
    /// Untextured triangles in GUI pixels, each corner carrying its own straight-alpha ARGB
    /// colour (`0xAARRGGBB`), which blends across the triangle. Either winding draws, under
    /// the current translation and clip ([`push_clip`](Self::push_clip)). If any corner is
    /// non-finite before or after translation, the whole call draws nothing.
    fn triangles(&mut self, triangles: &[[GuiVertex; 3]]) {
        unimplemented!("DrawContext::triangles")
    }
    /// Textured triangles using sprite `name` (a GUI sprite id such as `container/slot`,
    /// `minecraft:container/slot`, or `mymod:panel`, as well as dynamic textures and registered
    /// atlas sprites). Each corner carries a GUI-pixel position, a UV in the sprite's own pixels,
    /// and a straight-alpha ARGB tint (`0xAARRGGBB`). Either winding draws, under the current
    /// translation and clip ([`push_clip`](Self::push_clip)). Returns `false` and draws nothing
    /// if `triangles` is empty, the sprite is unknown, any corner or UV is non-finite before or
    /// after translation, or (for GUI atlas sprites) any UV falls outside the sprite's pixel
    /// bounds (`0..=width`, `0..=height`). Standalone dynamic textures keep their configured
    /// sampler addressing mode.
    fn sprite_triangles(&mut self, name: &str, triangles: &[[GuiTexturedVertex; 3]]) -> bool {
        unimplemented!("DrawContext::sprite_triangles")
    }
    /// Part `src` (`[x, y, w, h]` in the sprite's own pixels) of sprite
    /// `name` (a GUI sprite id such as `container/slot`, `minecraft:container/slot`,
    /// or `mymod:panel`, as well as dynamic textures and registered atlas sprites),
    /// drawn stretched into `dst` (`[x, y, w, h]` in GUI pixels), every texel
    /// multiplied by `tint` (`0xAARRGGBB`, a fluid's colour) when there is one.
    /// False when there is no such sprite.
    fn sprite(&mut self, name: &str, src: [f32; 4], dst: [f32; 4], tint: Option<u32>) -> bool {
        unimplemented!("DrawContext::sprite")
    }
    /// A quad of corners `corners` in order round it in GUI pixels, showing sprite `name`
    /// (same names as [`sprite`](Self::sprite): GUI sprites such as `container/slot` or
    /// `mymod:panel`, dynamic textures and registered atlas sprites), with `uv` the texture
    /// coordinates of each corner in sprite units (0 to 1 is the sprite once), every texel
    /// multiplied by `tint` (`0xAARRGGBB`) when there is one. For an atlas sprite every UV must
    /// stay in `0..=1`; a live dynamic texture samples UVs with its own sampler (repeat by
    /// default). Follows the current translation and clip ([`push_clip`](Self::push_clip)) as
    /// `triangles` does. False, with nothing drawn, when there is no such sprite, a corner, UV or
    /// translation is not finite, or an atlas sprite's UV is outside `0..=1`.
    fn sprite_quad(
        &mut self,
        name: &str,
        corners: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        tint: Option<u32>,
    ) -> bool {
        unimplemented!("DrawContext::sprite_quad")
    }
    /// Item `item`'s icon (`mymod:machine`) with its top left at `at`,
    /// `size` GUI pixels square (16 in a slot); false for an unknown item.
    fn item(&mut self, item: ItemKey, at: [f32; 2], size: f32) -> bool {
        unimplemented!("DrawContext::item")
    }
    /// A line of text at `(x, y)` in GUI pixels, in `argb` as vanilla's `GuiGraphics` takes it
    /// (`0xFFFFFFFF` is opaque white). Fully transparent text draws nothing, as vanilla's.
    fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
        unimplemented!("DrawContext::text")
    }
    /// [`text`](Self::text) scaled by `scale` about `at`, so a text-size setting
    /// scales the glyphs (and the shadow) as vanilla's pose scale does: `scale`
    /// 2.0 draws them twice as wide and tall, with `at` still the line's top
    /// left. A scale of 1.0 draws exactly as `text` does. A scale that is not
    /// finite, zero or negative draws nothing. The drawn width is
    /// `text_width(text) * scale`.
    fn text_scaled(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool, scale: f32) {
        unimplemented!("DrawContext::text_scaled")
    }
    /// Stack drawing does not enforce resident count or damage maxima. Unknown
    /// item identities or unrepresentable component payloads still refuse drawing.
    /// Draw a stack and its slot decorations, except the count, at `at`,
    /// `size` GUI pixels square. False when nothing was drawn: an unknown item
    /// or an empty stack (air, or a count of 0, as `ItemStack.isEmpty`).
    fn item_stack(&mut self, stack: &ItemStack, at: [f32; 2], size: f32) -> bool {
        unimplemented!("DrawContext::item_stack")
    }
    /// Paint GUI extraction calls through this window's atlas, including player faces.
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn gui_paint(&mut self, draws: &[GuiDraw]) -> Result<(), TextFormError> {
        unimplemented!("DrawContext::gui_paint")
    }
    /// [`gui_paint`](Self::gui_paint) with the refusal spelled out: a texture draw with zero
    /// texture size or a non-finite UV refuses the whole buffer
    /// ([`GuiPaintError::TextureSize`](crate::GuiPaintError::TextureSize)) before applying any
    /// changes, instead of folding into a [`TextFormError`]. The default keeps
    /// [`gui_paint`](Self::gui_paint)'s refusal as [`GuiPaintError::Text`].
    fn gui_paint_checked(&mut self, draws: &[GuiDraw]) -> Result<(), GuiPaintError> {
        self.gui_paint(draws).map_err(GuiPaintError::from)
    }
    /// Vanilla's nine-slice widget rendering. `color` is ARGB, as `fill` uses.
    fn gui_nine_slice(&mut self, sprite: &str, rect: [f32; 4], color: u32) {
        unimplemented!("DrawContext::gui_nine_slice")
    }
    /// A vanilla tooltip at the cursor, in GUI pixels.
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn gui_tooltip(&mut self, lines: &[Text], at: [f32; 2]) -> Result<(), TextFormError> {
        unimplemented!("DrawContext::gui_tooltip")
    }
    /// The width of `text` in GUI pixels, as `native_text` draws it on `draw` (`Font.width`).
    fn text_width(&self, text: &str) -> f32 {
        unimplemented!("DrawContext::text_width")
    }
    /// Fluid `fluid` (`minecraft:water`, `mymod:oil`) drawn as a square with its top left at `at`, `size`
    /// GUI pixels wide (16 in a slot): the sprite its look names (`data/<mod>/horizon/fluid/<name>.json`)
    /// tinted with its colour, else a flat square of the colour, which vanilla water and lava have. What a
    /// recipe viewer draws for a fluid stack; the slot and the amount are the mod's.
    fn fluid(&mut self, fluid: &str, at: [f32; 2], size: f32) {
        unimplemented!("DrawContext::fluid")
    }
    /// Draws `blocks`, a scene of block states at positions of its own (not
    /// the world's), into the box `rect` (x0, y0, x1, y1, GUI pixels) of a
    /// screen's `batch`, seen as `view` says: Create's Ponder scenes. Each
    /// block is drawn with its model, full bright and shaded by face, a face
    /// against a solid neighbour in the scene left out; a block with an
    /// `entity` (a mod's) is drawn by `block_entity_submit` as in the
    /// world too. A clocked copy of a type with a native scene ticker animates on
    /// the scene clock; otherwise it uses the client clock. What lies
    /// outside the box is cut off, and the scene has a depth of its own, so
    /// it never covers the screen's other drawing or is covered by it but in
    /// the order drawn. Draw it from a screen's drawing hook
    /// (`screen_draw`). A client's call; on a server it is refused.
    ///
    /// The scene may live too: entities standing in it (`scene.entities`, the
    /// descriptions [`entity`](Self::entity) takes, prepared and drawn by the same
    /// path, sorted with the blocks) and particles (the blocks' own animate ticks,
    /// `SCENE_ANIMATE_PICKS` picks a tick among its blocks, and the mod's), ticked by
    /// a clock the scene owns, kept per calling mod and clock id. A scene of blocks
    /// alone keeps no state. Refused by name ([`SceneError`]): over a cap (16
    /// entities, 512 live particles, 4 animating scenes a frame), an entity
    /// `entity` would refuse, or input that isn't drawable.
    /// API @API:scenes_in_screens@.
    fn draw_scene(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
    ) -> Result<(), SceneError> {
        Err(SceneError::Unavailable)
    }
    /// Draws the same scene as [`draw_scene`](Self::draw_scene), then draws `overlays`
    /// in the order given, with the same view and clip. The overlays blend with the scene
    /// according to their ARGB alpha and depth mode without occluding one another by depth.
    /// A bad overlay or more than [`SCENE_MAX_OVERLAYS`] overlays refuses the whole draw,
    /// without advancing the scene clock.
    fn draw_scene_with_overlays(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
        overlays: &[SceneOverlay],
    ) -> Result<(), SceneOverlayError> {
        Err(SceneError::Unavailable.into())
    }
    /// Draw a [`Scene`] with additional textured faces in its own coordinates. They
    /// use the scene's projection, scissor and depth along with its blocks, entities
    /// and particles, and do not need or change its clock. Invalid faces refuse the
    /// whole draw before it changes the scene's state.
    fn draw_scene_with_quads(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
        quads: &[SceneTexturedQuad],
    ) -> Result<(), SceneWithQuadsError> {
        Err(SceneWithQuadsError::Scene(SceneError::Unavailable))
    }
    /// Draw one scene, with rigid poses on selected ranges of its blocks.
    /// Pass sections in increasing block-index order, with nonempty,
    /// nonoverlapping ranges. Blocks outside the ranges stay still. Model and
    /// block-entity geometry move together. Culling against a solid neighbor
    /// only applies within the same section (or among the still blocks), so
    /// pulling a section away exposes both sides. All geometry shares one
    /// depth pass, including untouched entities and particles.
    ///
    /// The poses change drawing only: the clock, block simulation, and
    /// particles' collision grid still use the original cells. Use an empty
    /// section slice for the same draw as [`draw_scene`](Self::draw_scene).
    fn draw_scene_with_sections(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
        sections: &[SceneSection],
    ) -> Result<(), SceneSectionError> {
        Err(SceneError::Unavailable.into())
    }
    /// `GuiGraphics.enableScissor`: what this hook call draws from now on, until the matching
    /// [`pop_clip`](Self::pop_clip), is cut to `rect` (`[x, y, w, h]` in GUI pixels, as
    /// [`fill`](Self::fill) takes it), the visible part of a sprite, glyph or item kept.
    /// Clips nest: an inner one is cut to the one around it, so it never shows more than that
    /// does. A negative width or height clips everything. What a scrolling list, a scrolling
    /// label or a viewport into a larger page draws through; a scene from
    /// [`draw_scene`](Self::draw_scene) keeps its own box. The rectangle follows the current
    /// translation when opened and stays fixed on screen after that. A clip still open when
    /// the hook call returns is closed then, so it also cuts what later listeners of the same
    /// call draw: close what you open. Refuses a non-finite rectangle or a 65th open clip,
    /// leaving the clips as they were. A client's call; nothing is clipped on a server.
    fn push_clip(&mut self, rect: [f32; 4]) -> Result<(), GuiClipRefusal> {
        unimplemented!("DrawContext::push_clip")
    }
    /// `GuiGraphics.disableScissor`: closes the clip [`push_clip`](Self::push_clip) opened
    /// last, so what is drawn next is cut only by the clips around it. Refuses with
    /// [`GuiClipRefusal::NoneOpen`] when this hook call has none open.
    fn pop_clip(&mut self) -> Result<(), GuiClipRefusal> {
        unimplemented!("DrawContext::pop_clip")
    }
    /// `GuiGraphicsExtractor.requestCursor`: the mouse cursor becomes `shape` for this frame, as
    /// vanilla shows the hand over its buttons and the I-beam over its text fields. Ask in each
    /// frame the mouse is over your control ([`ClientHost::cursor`](crate::ClientHost)): a frame
    /// that asks for nothing shows the arrow, so there is nothing to reset. The frame's last
    /// request wins, the game's own widgets included. Nothing shows while the pointer is
    /// grabbed, with the player's Allow Cursor Changes option off, or while the keyboard or a
    /// controller drives the screen.
    fn request_cursor(&mut self, shape: CursorShape) {
        unimplemented!("DrawContext::request_cursor")
    }
    /// Draws living entity `entity` standing in `view.rect`, `view.size` GUI
    /// pixels a block, turned as `view.look` says: vanilla's
    /// `InventoryScreen.renderEntityInInventoryFollowsMouse` (`GuiEntityLook::At`
    /// the cursor) and `renderEntityInInventory` (`GuiEntityLook::Turned`), as
    /// a mob page, an entity icon or a data model's mob shows it. It is drawn by
    /// its type's renderer as in the world (a mod's `register_entity_renderers`
    /// renderer and `register_entity_layers` layers included, else the vanilla
    /// model), full bright, lit by `Lighting.ENTITY_IN_UI`'s two lights, with a
    /// depth of its own and cut off at the box. A client's call from a drawing
    /// hook (`screen_draw`, `gui_render_post`); on a server it is refused.
    fn entity(&mut self, entity: &GuiEntity, view: GuiEntityView) -> Result<(), GuiEntityError> {
        Err(GuiEntityError::Unavailable)
    }
    /// `Screen.extractMenuBackground`: draws the tiled menu background (32x32) across `rect`
    /// (`[x, y, w, h]` in GUI pixels). If `in_world` is true, uses the dark translucent
    /// texture (`gui/inworld_menu_background`); otherwise uses the opaque dirt-like
    /// texture (`gui/menu_background`). API @API:screen_transparent_background@.
    fn draw_menu_background(&mut self, rect: [f32; 4], in_world: bool) {
        unimplemented!("DrawContext::draw_menu_background")
    }
    /// `GuiGraphics.blurBeforeThisStratum` (`Screen.extractBlurredBackground`): what this frame's
    /// GUI drew before the call, with the panorama or world under it, is blurred by the player's
    /// menu background blur (`menuBackgroundBlurriness`; nothing at 0), and what is drawn after stays
    /// sharp: a mod's modal over its own page or screen. One boundary a frame, the last call's.
    /// API @API:screen_transparent_background@.
    fn blur_behind(&mut self) {
        unimplemented!("DrawContext::blur_behind")
    }
    /// Frosted glass: blurs, inside `rect` (`[x, y, w, h]` in GUI pixels) with its corners rounded
    /// by `corner_radius`, what this frame drew before the call, the world included. What is drawn
    /// after stays sharp, so draw the panel's tint and text next. In HUD overlays and screens alike,
    /// and each call costs a few passes over its own pixels, so a frame blurs four regions at most,
    /// over all mods and including ones off the screen: further calls draw nothing and return false.
    /// `strength` is the blur's reach in framebuffer pixels, as `menuBackgroundBlurriness` counts
    /// it, up to 64; `None` takes the player's own setting. It follows the current translation and
    /// clip ([`push_clip`](Self::push_clip)). Returns whether the request was accepted; rendering can still be
    /// skipped if resources are unavailable. False for a number that is not
    /// finite, coordinates above 1e15 GUI pixels in magnitude, a rectangle without area, a strength under 1 (`None` with the player's blur off),
    /// or once the frame's four regions are taken.
    /// API @API:screen_transparent_background@.
    fn blur_region(&mut self, rect: [f32; 4], corner_radius: f32, strength: Option<f32>) -> bool {
        unimplemented!("DrawContext::blur_region")
    }
    /// Repeats sprite `sprite` across `rect` (`[x, y, w, h]` in GUI pixels) with each tile
    /// sized `size` GUI pixels square, tinted by `argb`. False when the sprite is not in the HUD atlas.
    /// API @API:screen_transparent_background@.
    fn tiled_sprite(&mut self, sprite: &str, rect: [f32; 4], size: f32, argb: u32) -> bool {
        unimplemented!("DrawContext::tiled_sprite")
    }
    /// Draw an item stack with custom count/decoration text (or None) at `at` in GUI units.
    /// Uses the same nonresident stack encoding as `item_stack`, not write validation.
    fn gui_draw_item_with(&mut self, stack: &ItemStack, at: [f32; 2], text: Option<&str>) {
        unimplemented!("DrawContext::gui_draw_item_with")
    }
    /// Draw an item stack with custom count/decoration text (or None) at `at` in GUI units,
    /// multiplying every emitted vertex colour (item, enchantment glint, and decorations) by the
    /// straight-alpha ARGB `argb`. `0xFFFFFFFF` matches
    /// [`gui_draw_item_with`](Self::gui_draw_item_with); a zero alpha (`argb >> 24 == 0`) draws
    /// nothing. Uses the same nonresident stack encoding as `item_stack`, not write validation.
    fn gui_draw_item_tinted(
        &mut self,
        stack: &ItemStack,
        at: [f32; 2],
        text: Option<&str>,
        argb: u32,
    ) {
        if argb >> 24 != 0 {
            self.gui_draw_item_with(stack, at, text);
        }
    }
    /// A button as the game's screens draw one (`AbstractButton`): `label` centred on the
    /// `widget/button` sprite (`button_highlighted` when `highlighted`, `button_disabled` and
    /// grey when not `active`), scrolling when it doesn't fit, and recorded for the narrator and
    /// a controller's focus. `rect` is `[x, y, w, h]` in GUI pixels.
    /// [`Self::widget_button_with_sprites`] is that same draw with custom sprites.
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn widget_button(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
    ) -> Result<(), TextFormError> {
        unimplemented!("DrawContext::widget_button")
    }
    /// [`widget_button`](Self::widget_button) with custom per-state GUI atlas sprites: when
    /// `sprites` is `Some`, draws the sprite for the button's state (falling back to `normal`,
    /// then to the vanilla nine-slice sprite if absent or unknown) stretched across `rect`, and
    /// shifts only the label by `sprites.label_offset` when finite; pass `None` for vanilla art.
    /// See [`Self::widget_button_with_state`] for a button retained by a group.
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn widget_button_with_sprites(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
        sprites: Option<&ButtonSprites>,
    ) -> Result<(), TextFormError> {
        unimplemented!("DrawContext::widget_button_with_sprites")
    }
    /// A text field as the game's screens draw one (`EditBox`): its text from the first
    /// character `field.scroll` shows, scrolled on to keep the cursor in view, the selection
    /// highlighted, the caret, the suggestion, the `widget/text_field` sprite when bordered, and
    /// a record for the narrator and a controller's focus. Answers the scroll it drew with and
    /// the x of each shown character boundary, for the next press. See [`Self::widget_text_field_with_state`] for a retained field.
    fn widget_text_field(&mut self, field: &TextFieldView) -> TextFieldLayout {
        unimplemented!("DrawContext::widget_text_field")
    }
    /// Draw and narrate a non-interactive label in a clipped GUI rectangle. The active
    /// language and font determine line breaks, scrolling and ellipsis.
    fn widget_label(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        layout: LabelLayout,
        argb: u32,
    ) -> Result<(), TextFormError> {
        unimplemented!("DrawContext::widget_label")
    }
    /// Draw, narrate and register a retained control. `next` is the next cycle label.
    /// Use [`crate::client::widgets::Widgets`] for input.
    fn widget_control(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        next: Option<&Text>,
        face: WidgetFace,
        state: WidgetState,
    ) -> Result<(), TextFormError> {
        unimplemented!("DrawContext::widget_control")
    }
    /// [`Self::widget_button_with_sprites`] with a stable identity and separate hover and focus.
    fn widget_button_with_state(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        sprites: Option<&ButtonSprites>,
        state: WidgetState,
    ) -> Result<(), TextFormError> {
        self.widget_button_with_sprites(
            rect,
            label,
            state.active,
            state.active && (state.hovered || state.focused),
            sprites,
        )
    }
    /// [`Self::widget_text_field`] with a stable identity and explicit enabled state. The
    /// snapshot uses its accessible name. The value stays private to the editor.
    fn widget_text_field_with_state(
        &mut self,
        field: &TextFieldView,
        state: WidgetState,
    ) -> TextFieldLayout {
        self.widget_text_field(field)
    }
    /// Draw a [`InputGlyph`] at the top-left of its layout box, using its stock artwork or key
    /// label. `argb` multiplies its colours (`0xFFFFFFFF` leaves them unchanged). Returns `false`
    /// when the surface cannot draw the glyph or the position is not finite.
    fn input_glyph(&mut self, glyph: &InputGlyph, at: [f32; 2], argb: u32) -> bool {
        false
    }
    /// Registers `rect` (`[x, y, w, h]` in GUI pixels) as a controller focus target of `kind` for
    /// this frame, as the game's own sliders, list rows and tabs register theirs. It draws nothing:
    /// draw the control yourself. Register what takes input each frame you draw it, from a screen's
    /// drawing hook (`screen_render_post`); a frame that registers nothing leaves nothing to focus.
    ///
    /// A target with the same rectangle as a button drawn this frame
    /// ([`widget_button`](Self::widget_button)) gives that button the explicit kind. Call
    /// this after drawing the button to make it a slider, row or tab. A target whose middle the open
    /// clip ([`push_clip`](Self::push_clip)) cuts away is not registered, so a scrolled list's
    /// hidden rows stay out of reach until it scrolls them in. A slider's `track` follows the
    /// translation as `rect` does. True when the target was registered. False, with nothing
    /// registered, for a rectangle that is not finite or has no area, a slider whose value or
    /// track is not finite or whose track has no width, a target clipped away, or a kind this game
    /// doesn't know. A full frame (1,024 targets) also returns false.
    /// A slider's value is clamped to 0..=1.
    fn focus_target(&mut self, rect: [f32; 4], kind: FocusKind) -> bool {
        false
    }
    /// Registers `rect` (`[x, y, w, h]` in GUI pixels) as a list drawn this frame, scrolled
    /// `amount` GUI pixels of `max`, as the game's own lists register theirs: a D-pad step past the
    /// last row it shows scrolls it on (send the scroll to your list through
    /// `screen_mouse_scrolled_pre`, as the mouse wheel's) and the focus goes on to the row it
    /// brings in. Route the right stick's wheel events to the intended list in your
    /// scroll handler. Register visible rows with [`focus_target`](Self::focus_target).
    /// It draws nothing. True when the list was registered. False, with nothing registered, for a
    /// rectangle that is not finite or has no area, an amount or maximum that is not finite, or a
    /// list with nothing to scroll (`max` 0 or less). A list with its center outside
    /// the clip or beyond the frame's 1,024 lists returns false too. `amount` is clamped to 0..=`max`.
    fn scroll_area(&mut self, rect: [f32; 4], amount: f32, max: f32) -> bool {
        false
    }

    /// Save the current GUI translation. Returns false without changing it when eight
    /// translations are already saved. Every listener of a hook call shares the translation,
    /// so pop what you push: an unpopped one moves what later listeners of the same call draw,
    /// and is discarded only when the hook call returns.
    fn push_translation(&mut self) -> bool {
        unimplemented!("DrawContext::push_translation")
    }
    /// Add `by` in GUI pixels to the translation for subsequent draws. Returns false and
    /// leaves it unchanged if the result is not finite.
    fn translate(&mut self, by: [f32; 2]) -> bool {
        unimplemented!("DrawContext::translate")
    }
    /// The current GUI translation in pixels. Starts at `[0.0, 0.0]` in each hook call.
    fn translation(&self) -> [f32; 2] {
        unimplemented!("DrawContext::translation")
    }
    /// Restore the last saved translation. Returns false if this hook call has none saved.
    fn pop_translation(&mut self) -> bool {
        unimplemented!("DrawContext::pop_translation")
    }
    /// The frame's gameplay-time advance in ticks (`DeltaTracker.getGameTimeDeltaTicks`),
    /// not the partial tick or the wall-clock GUI easing delta.
    fn game_time_delta_ticks(&self) -> f32 {
        unimplemented!("DrawContext::game_time_delta_ticks")
    }
    /// The stock HUD hotbar panel's top-left in absolute GUI pixels. Available while its
    /// items are drawn and in `gui_layer_post` for `minecraft:hotbar`; not for inventory
    /// slots, the spectator hotbar, or a hidden or cancelled hotbar.
    fn hotbar_origin(&self) -> Option<[f32; 2]> {
        unimplemented!("DrawContext::hotbar_origin")
    }
    /// Draw only the normal bar, cooldown shade and count for a non-empty stack at `at`
    /// (its icon's top-left in GUI pixels). `None` uses the stack's count; `Some` overrides
    /// it, including with an empty string. Unlike [`gui_draw_item_with`](Self::gui_draw_item_with),
    /// this does not draw the icon or call `item_decorations` again.
    fn gui_draw_item_decorations_with(
        &mut self,
        stack: &ItemStack,
        at: [f32; 2],
        text: Option<&str>,
    ) {
        unimplemented!("DrawContext::gui_draw_item_decorations_with")
    }
    /// Draws a player preview with the normal skin layers and the same lighting, look and
    /// clipping as [`Self::entity`]. Works on the title screen once the player model is loaded,
    /// with no player entity or world. `texture` must name a 64 by 64 dynamic RGBA texture created
    /// by the calling mod. `model` selects the wide or slim arms.
    fn player_skin(
        &mut self,
        texture: &Identifier,
        model: PlayerModel,
        view: GuiEntityView,
    ) -> Result<(), GuiPlayerSkinError> {
        Err(GuiPlayerSkinError::Unavailable)
    }
    /// Draws a Minecraft player profile without a world, with the skin and arm width chosen
    /// by the profile. The client resolves names and UUIDs through its bounded profile cache.
    /// Until resolution and upload finish, returns [`GuiPlayerProfileError::Pending`].
    /// An offline local profile uses the launcher's local skin or its usual default model.
    fn player_profile(
        &mut self,
        profile: &GuiPlayerProfile,
        view: GuiEntityView,
    ) -> Result<(), GuiPlayerProfileError> {
        Err(GuiPlayerProfileError::Unavailable)
    }
    /// [`player_skin`](Self::player_skin) wearing and holding `equipment`: armour, an elytra,
    /// what the head slot shows and both hands, as `InventoryScreen`'s player draws them
    /// (`HumanoidArmorLayer`, `WingsLayer`, `CustomHeadLayer`, `ItemInHandLayer`). No real
    /// player or inventory is read or changed, mods' entity layers do not run for it, and it
    /// draws no cape. Refuses as [`PlayerEquippedPreviewError`] lists, drawing nothing. An
    /// engine without this call refuses a wasm mod that imports it, whole, when it loads.
    fn player_skin_equipped(
        &mut self,
        texture: &Identifier,
        model: PlayerModel,
        equipment: &PlayerPreviewEquipment,
        view: GuiEntityView,
    ) -> Result<(), PlayerEquippedPreviewError> {
        Err(PlayerEquippedPreviewError::Unavailable)
    }
    /// [`player_profile`](Self::player_profile) wearing and holding `equipment`, drawn as
    /// [`player_skin_equipped`](Self::player_skin_equipped) draws it. The profile is resolved
    /// and cached as `player_profile` does it: nothing more is asked of anyone.
    fn player_profile_equipped(
        &mut self,
        profile: &GuiPlayerProfile,
        equipment: &PlayerPreviewEquipment,
        view: GuiEntityView,
    ) -> Result<(), PlayerEquippedPreviewError> {
        Err(PlayerEquippedPreviewError::Unavailable)
    }
}
/// What a block entity, mob or player submit hook draws with, in blocks under a pose stack (`PoseStack`): one per hook call.
pub trait BlockEntityDrawContext {
    /// `PoseStack.pushPose`: `pop` comes back to the pose as it is now.
    fn push(&mut self) {
        unimplemented!("BlockEntityDrawContext::draw_push")
    }
    /// `PoseStack.popPose`; the block's own pose is never popped.
    fn pop(&mut self) {
        unimplemented!("BlockEntityDrawContext::draw_pop")
    }
    /// Moves what is drawn next by `by`, in blocks.
    fn translate(&mut self, by: [f32; 3]) {
        unimplemented!("BlockEntityDrawContext::draw_translate")
    }
    /// Turns what is drawn next by `degrees` about `axis` (counterclockwise
    /// seen from the axis' positive end, as `Axis.rotationDegrees`) through
    /// `pivot`, in blocks from the pose's origin: `[0.5; 3]` is the block's centre.
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        unimplemented!("BlockEntityDrawContext::draw_rotate_about")
    }
    /// Scales what is drawn next by `by` about the pose's origin.
    fn scale(&mut self, by: [f32; 3]) {
        unimplemented!("BlockEntityDrawContext::draw_scale")
    }
    /// Keeps what this call drew, with neither `block_entity_submit` nor
    /// `block_entity_render_bounding_box` called until its dimension, state,
    /// block entity, light, font glyph cache, or resource packs/renderer atlas
    /// change, the world is left, or the block entity goes undrawn for 100 game
    /// ticks (or game time jumps backwards) and is swept. Parts marked with
    /// `spin` keep turning on the animation clock (`animation_time`); other
    /// geometry stays as submitted. Do not bake frame-dependent values into kept
    /// vertices: item glint and time-dependent item models stop where they were,
    /// and neighboring blocks do not invalidate the cache.
    fn keep(&mut self) {
        unimplemented!("BlockEntityDrawContext::draw_keep")
    }
    /// The frame's partial tick, 0 to 1 (`BlockEntityRenderState`).
    fn partial(&self) -> f32 {
        unimplemented!("BlockEntityDrawContext::draw_partial")
    }
    /// The level's game time, or the scene's tick for a ticking scene block entity.
    fn game_time(&self) -> i64 {
        unimplemented!("BlockEntityDrawContext::draw_game_time")
    }
    /// The frame on this client's animation clock, in ticks with the partial tick: what
    /// turns `spin` parts. It counts the ticks this client's level has run (vanilla's
    /// `TextureManager.tick` count): pausing and `/tick freeze` hold it, and the server's
    /// time updates never set it back, unlike `game_time`. Each client counts from its
    /// own start, so it means nothing on the server or to another client.
    /// A ticking scene block entity uses its scene's tick and partial tick instead.
    fn animation_time(&self) -> f64 {
        unimplemented!("BlockEntityDrawContext::draw_animation_time")
    }
    /// The light the helpers draw with: the block's own
    /// (`LevelRenderer.getLightCoords`), 16 times sky light in bits 0..8 and
    /// 16 times block light in bits 8..16.
    fn light(&self) -> u32 {
        unimplemented!("BlockEntityDrawContext::draw_light")
    }
    /// Lights what is drawn next with `light` (as `native_draw_light` reads it).
    fn set_light(&mut self, light: u32) {
        unimplemented!("BlockEntityDrawContext::draw_set_light")
    }
    /// What is drawn next shows the enchanted armour glint, as an enchanted piece of armour
    /// does (`RenderTypes.armorCutoutNoCullGlint`: `enchanted_glint_armor` scrolling over the
    /// quads' own texture coordinates on their atlas), until `set_glint(false)`: what a mod's
    /// worn armour drawn in an entity layer shows when its stack `has_foil`. It covers quads,
    /// boxes, blocks, models and model parts; items keep their own foil, and text, terrain
    /// models and fluids show none.
    fn set_glint(&mut self, glint: bool) {
        unimplemented!("BlockEntityDrawContext::draw_set_glint")
    }
    /// `RenderTypes.text`: with `false`, what is drawn next is lit as text is (`AllIcons.render`
    /// draws Create's in-world icons so), by its light and tint alone, with no shading by the way
    /// it faces, until `set_shade(true)`. Shaded, an entity's faces take `Lighting`'s two level
    /// lights (a face towards north or south about 0.74 of its colour, east or west about 0.5,
    /// down 0.4). It covers quads, boxes, blocks, models and model parts. Text and fluid boxes are
    /// never shaded by direction, `terrain_model` has its own `shade` option, and items keep their
    /// own lighting. Each call starts shaded; kept geometry (`keep`) stays as it was drawn. Under
    /// a shader pack the pack gets these faces' unshaded colour and their normal, and lights
    /// them as the rest of the block entity or mob.
    /// `unlit(true)` overrides shading and light. `unlit(false)` restores the latest
    /// `set_shade` and `set_light` settings.
    fn set_shade(&mut self, shade: bool) {
        unimplemented!("BlockEntityDrawContext::draw_set_shade")
    }
    /// What is drawn next is full bright with no directional shading while `on`, until
    /// `unlit(false)` or the end of the draw: vanilla's `eyes` render type (`RenderTypes.eyes`,
    /// the look of a spider's or an enderman's eyes: every face the texture times the tint,
    /// whatever way it faces and however dark it is around it) and NeoForge's unlit render
    /// types. It covers quads, boxes, blocks, models, model parts and items, lit at full light
    /// (15 block, 15 sky) whatever `set_light` says; text keeps its own `glowing`, and terrain
    /// models and fluids are unchanged. Off when a draw starts.
    fn unlit(&mut self, on: bool) {
        unimplemented!("BlockEntityDrawContext::draw_unlit")
    }
    /// In an entity layer (`EntityRenderLayer::submit`), moves what is drawn next into vanilla's
    /// model frame of the entity: the pose `LivingEntityRenderer` draws the model and its layers
    /// in, after the bed offset, the entity's scale, `setupRotations` (lying in a bed, the swim
    /// and elytra tilt as they ease in and out, death, a riptide spin, upside down, the frozen
    /// shake), `scale(-1, -1, 1)`, the renderer's own scale (15/16 for a player) and
    /// `translate(0, -1.501, 0)`. There +y is down, the front is towards -z and the origin is the
    /// model's root, 24 texels above the feet, in blocks: the frame a Java `RenderLayer` gets.
    /// A humanoid's posed parts are in it, so a tree posed from them and drawn with `model_part`
    /// lies on the body with no more steps. It multiplies the current pose by the step from the
    /// layer's first pose (at the feet, turned with the body) to that frame, so call it once, at
    /// the start. True when it did; false, with the pose unchanged, in any other draw (a block
    /// entity, a render hook, an entity renderer).
    fn model_frame(&mut self) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_model_frame")
    }
    /// Shades the default geometry of the hand `render_hand` is asked about (the arm, the item
    /// or the map, not what mods draw with this context) with the registered render pipeline
    /// `pipeline`: its `pipeline_fragment` is given, for each fragment vanilla would draw,
    /// `color` (vanilla's colour, tint, light and glint included), `texel` and `light`, and its
    /// result takes vanilla's colour's place. Returning `input.color` changes nothing. The
    /// hand keeps its own depth and blending, whatever the pipeline registered, and has no
    /// `position` (zero) or `frame.eye`. The pipeline must be a WGSL one with no texture, scene
    /// depth, buffers or depth writes: `Invalid` otherwise, and outside `render_hand`. The last
    /// call in a hook wins. Under a shader pack it is accepted and not applied. Client-side.
    fn shade_hand(
        &mut self,
        pipeline: crate::RenderPipelineRef,
    ) -> Result<(), crate::RenderPipelineError> {
        unimplemented!("BlockEntityDrawContext::draw_shade_hand")
    }
    /// Draws a quad with `corners` in blocks under `draw`'s pose, in a model
    /// face's order (top left, bottom left, bottom right, top right as seen
    /// from its front), textured with the `uv` rectangle (u0, v0, u1, v1 in
    /// texels of 16 per side) of `sprite` (`mymod:entity/screen`,
    /// `mymod:block/casing`, `block/stone`) times the 0xRRGGBB `tint`
    /// (0xFFFFFF for none). False for an unknown sprite.
    fn quad(&mut self, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], tint: u32) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_quad")
    }
    /// Draws a quad with `corners` in blocks under `draw`'s pose (top left, bottom left, bottom
    /// right, top right as seen from its front) under `render_type` (from
    /// [`RenderAssets::entity_solid`], [`RenderAssets::entity_cutout`] or
    /// [`RenderAssets::entity_translucent`]), with unit-square per-corner `uv` coordinates
    /// (`[0.0, 0.0]` to `[1.0, 1.0]`) and 0xRRGGBB `tint` (`0xFFFFFF` for none).
    ///
    /// Samples the dynamic texture live when the frame draws, so per-frame updates via
    /// `update_dynamic_texture` or `update_dynamic_texture_region` appear without rebuilding
    /// geometry. Returns `false` and draws nothing when `render_type` is unknown, the dynamic
    /// texture is not live at submission time, a corner or UV is non-finite, or during a
    /// first-person hand draw.
    fn textured_quad(
        &mut self,
        render_type: RenderTypeRef,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        tint: u32,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_textured_quad")
    }
    /// Draws a box from `from` to `to` (texels of 16 per block, as a block
    /// model's element) under `draw`'s pose, with the faces given, by
    /// `Direction` (down, up, north, south, west, east), baked as a model
    /// element's are (`FaceBakery`), times the 0xRRGGBB `tint`. A turned box
    /// is drawn under a turned pose (`BlockEntityDraw::rotate_about`). False
    /// when a face's sprite is unknown; that face is left out.
    fn cube(
        &mut self,
        from: [f32; 3],
        to: [f32; 3],
        faces: [Option<CubeFace<'_>>; 6],
        tint: u32,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_cube")
    }
    /// Draws block `block`'s model (`mymod:cog`, any block with a model) in
    /// the state with `properties` (`[("axis", "x")]`, the rest default)
    /// under `draw`'s pose, as vanilla's `submitBlockModel` draws a block in
    /// an entity's place: a block's baked model, with its default tints, plus
    /// its default special-renderer geometry (chests, shulker boxes, banners,
    /// heads, bells, conduits, decorated pots, enchanting table books, copper
    /// golem statues, end portals, and end gateways) with no block entity
    /// data. A moving part that is no block is a standalone model
    /// (`native_draw_model`). False for an unknown block or property.
    fn block(&mut self, block: BlockKey, properties: &[(&str, &str)]) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_block")
    }
    /// Draws the mod block entity `entity` (its type and saved fields) of a
    /// block in state `state` under `draw`'s pose, as it is drawn in the world:
    /// the block's part draws a copy of it with `block_entity_submit`, from the
    /// block's lower north-west corner, with this frame's clocks and light. A
    /// block that is not in the world shows what its block entity draws: a
    /// carried block, a block in a mob's hands, a block that moves. The block's
    /// model is not drawn: draw it with [`block`](Self::block). The copy's
    /// `keep` does nothing, and its `spin` parts are turned to this frame. The
    /// part sees this frame's block position and no world around it, as a
    /// scene's block (`Scene`) does, so `block_entity_render_bounding_box` is
    /// not asked for the copy. False, with nothing drawn, for an unknown
    /// state, a block entity no part drew, and a call from inside such a draw
    /// (one level only).
    fn block_entity(&mut self, state: BlockState, entity: &SceneBlockEntity) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_block_entity")
    }
    /// Draws `stack` under `draw`'s pose as an item is drawn in the world
    /// (`ItemModelResolver.updateForTopItem` and `ItemStackRenderState.submit`), centred on the
    /// pose's origin, in its model's `display` transform: `Fixed` as a
    /// campfire's or an item frame's, `Ground` as a dropped item's. `seed`
    /// picks among random models (a campfire passes its slot plus its
    /// position's hash). `owner_yaw` makes the block entity the item's
    /// owner (`ItemOwner`), at the block's centre and turned that many
    /// degrees (`getVisualRotationYInDegrees`), as a shelf is: a compass on
    /// it points to its target from there. None draws it with no owner, as
    /// a campfire does. False for an empty stack or one with no model. The
    /// client's copy of a block entity has no item slots (`entity.items` is
    /// empty there): send the stacks you draw in
    /// `block_entity_update_tag` and read them from `entity.nbt`.
    fn item(
        &mut self,
        stack: &ItemStack,
        display: ItemDisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_item")
    }
    /// Draws `stack` as [`item`](Self::item) does, multiplying every vertex colour by
    /// straight-alpha `argb` (`0xAARRGGBB`), tinted layers included.
    ///
    /// When the alpha byte is below `255`, plain and foil item quads move to the translucent
    /// item sheet so they draw alpha-blended (in submission order, like the other translucent
    /// items); foil quads take a faded-glint sheet whose alpha follows the tint rather than
    /// stopping at the glint strength. Quads already on the translucent plain sheet or using
    /// special overlays keep their material and take only the colour.
    /// `0xFFFFFFFF` draws identically to `item`. A zero alpha draws nothing and returns `false`.
    fn item_tinted(
        &mut self,
        stack: &ItemStack,
        display: ItemDisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
        argb: u32,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_item_tinted")
    }
    /// What is drawn next turns by itself: `degrees_per_tick` degrees each tick of the
    /// animation clock (`animation_time`; a shaft at `rpm` turns `rpm * 0.3`), about `axis`
    /// through `pivot`, both in blocks from the block's corner whatever the pose,
    /// counterclockwise seen from the axis' positive end. Its angle is
    /// `animation_time * degrees_per_tick + phase`: parts drawn with the same speed keep
    /// their phases apart (a cog meshing with its neighbour). Draw the part at rest; the
    /// game turns it each frame, and with `keep` without asking again until the block
    /// entity changes. With a new speed, pass `old_angle - animation_time() * new_speed`
    /// as the phase to keep the part where it was. Quads drawn while it is active are lit
    /// where they turn to. Until `still` or the next `spin`. A mob's frame draws it at rest.
    fn spin(&mut self, axis: [f32; 3], pivot: [f32; 3], degrees_per_tick: f32, phase: f32) {
        unimplemented!("BlockEntityDrawContext::draw_spin")
    }
    /// What is drawn next stands still again, after `spin`.
    fn still(&mut self) {
        unimplemented!("BlockEntityDrawContext::draw_still")
    }
    /// Draws the resolved standalone model under `draw`'s pose: unturned, from
    /// the block's lower north-west corner, lit by `draw.light`. Faces with a tint
    /// index are multiplied by `tint` (`0xAARRGGBB`, the same as [`crate::WorldQuad::color`];
    /// `0xFFFFFFFF` for none), alpha included. Faces with no tint index stay opaque.
    /// A stale generation or absent slot returns an error without appending geometry.
    fn model(&mut self, model: ModelRef, tint: u32) -> Result<(), ModelError> {
        unimplemented!("BlockEntityDrawContext::draw_model")
    }
    /// Draws the resolved standalone or block-state model under `draw`'s pose, as [`Self::model`]
    /// places it, with the terrain's own materials: the block sprites (animated, mipmapped with the
    /// moving-block sampler), back faces culled, colour and depth written (opaque or sorted translucent),
    /// lit by `draw.light` raised by each quad's own emission. `options` picks the material
    /// (each quad's `solid`, `cutout`, `cutout_mipped` or `translucent`, or one for all: cutout
    /// discards under alpha 0.1, cutout-mipped under 0.5, translucent
    /// alpha-blends far to near with cutout 0.1 and depth writes), the directional shading
    /// (independent of light), one sprite drawn as another with moved UVs, a UV shrink, a
    /// `0xRRGGBB` tint on quads with a tint index. A refusal draws nothing.
    fn terrain_model(
        &mut self,
        model: ModelRef,
        options: TerrainModelOptions<'_>,
    ) -> Result<(), TerrainModelError> {
        unimplemented!("BlockEntityDrawContext::draw_terrain_model")
    }
    /// Like [`Self::terrain_model`], multiplying every quad by `0xAARRGGBB` after baked colour
    /// and tint. An alpha below `0xFF` draws the model translucent.
    fn terrain_model_colored(
        &mut self,
        model: ModelRef,
        options: TerrainModelOptions<'_>,
        color: u32,
    ) -> Result<(), TerrainModelError> {
        unimplemented!("BlockEntityDrawContext::terrain_model_colored")
    }
    /// Draws `text` under `draw`'s pose as vanilla's `Font.drawInBatch` draws a component in
    /// the world (a sign's line, a text display's): in the pose's x-y plane, one unit a font
    /// pixel, y down, its left end at `at`, facing +z. Scale the pose first as a sign does
    /// (`draw.scale([1.0 / 64.0, -1.0 / 64.0, 1.0 / 64.0])` for its letters, 8 pixels high).
    /// Styles are drawn as name tags and text displays draw them: each span's colour (the
    /// rest in the 0xRRGGBB `color`), bold, italic, underline, strikethrough, obfuscated, its
    /// font, inline objects and `§` codes, right-to-left text in visual order. `glowing` text
    /// is full bright (a glow ink sac's), the rest lit by `light`. With `outline`, a 0xRRGGBB
    /// colour (`Some(0)` is black), each glyph is ringed with it as glowing sign text is
    /// (`Font.drawInBatch8xOutline`; nine glyphs' worth of quads each). Returns the width
    /// drawn, in font pixels (`Font.width`): centre a line by starting it at minus half its
    /// width. Obfuscated glyphs change only when the block is drawn again: kept text stands
    /// still. Clamp text read from NBT, and widen `block_entity_render_bounding_box`
    /// for a long line. API @API:draw_text@.
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn text(
        &mut self,
        text: &Text,
        at: [f32; 2],
        color: u32,
        glowing: bool,
        outline: Option<u32>,
    ) -> Result<f32, TextFormError> {
        unimplemented!("BlockEntityDrawContext::draw_text")
    }
    /// The width of `text` in font pixels, as `text` draws it, styles included
    /// (`Font.width`), to lay a line out before drawing it.
    /// Refuses text deeper than 512 component nodes.
    fn text_width(&self, text: &Text) -> Result<f32, TextFormError> {
        unimplemented!("BlockEntityDrawContext::draw_text_width")
    }
    /// Draws model part `part` and the parts under it under `draw`'s pose, as
    /// vanilla's `ModelPart.render` does: each part moved to its place (in
    /// texels, 16 to a block), turned about z, then y, then x, and scaled,
    /// its faces textured from `sprite` (`mymod:entity/golem`, a content
    /// mod's `assets/mymod/textures/entity/golem.png`, or vanilla's
    /// `entity/zombie/zombie`) times the 0xRRGGBB `tint`. A part that isn't
    /// `visible` draws nothing, one that skips drawing (`skip_draw`) only its
    /// children. A mob's model is built in the model's own frame (+y down,
    /// its front towards -z, its feet 24 texels down): in `render_living_pre`,
    /// `draw.scale([1.0, -1.0, -1.0])` then `draw.translate([0.0, -1.501,
    /// 0.0])` first, as `LivingEntityRenderer` does. False for an unknown
    /// sprite. API @API:model_layers@.
    fn model_part(&mut self, part: &ModelPart, sprite: &str, tint: u32) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_model_part")
    }
    /// Draws the kept model `model` (from [`DrawClientHost::keep_model`]) as
    /// [`model_part`](Self::model_part) draws the same tree: the same faces, sprite, tint,
    /// glint, light and pose. Each entry of `parts` gives one part, by its index
    /// ([`ModelPart::part_index`]), a pose (as `load_pose` sets it) and whether it shows, for
    /// this draw only; the kept tree does not change, and parts not listed draw as kept. A part
    /// listed twice takes the last entry. False, with nothing drawn, for an unknown or freed
    /// handle, an unknown sprite, an index not below `model.parts`, more than
    /// [`KEPT_MODEL_MAX_PARTS`] entries, or a pose number that is not finite.
    /// API @API:model_layers@.
    fn kept_model(
        &mut self,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_kept_model")
    }
    /// Like [`model_part`](Self::model_part), with vanilla's red hurt overlay on this draw
    /// only. Pass [`LivingRenderState::has_red_overlay`](crate::LivingRenderState::has_red_overlay)
    /// each frame to flash while hurt or dying. The overlay mixes over the tinted, shaded
    /// texture before the lightmap and glint, leaving cutouts clear. `false` draws normally.
    fn model_part_with_hurt_overlay(
        &mut self,
        part: &ModelPart,
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_model_part_with_hurt_overlay")
    }
    /// Like [`kept_model`](Self::kept_model), with the same per-draw red overlay as
    /// [`model_part_with_hurt_overlay`](Self::model_part_with_hurt_overlay). The kept tree
    /// and subsequent draws are unchanged.
    fn kept_model_with_hurt_overlay(
        &mut self,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        unimplemented!("BlockEntityDrawContext::draw_kept_model_with_hurt_overlay")
    }
    /// Draws `stack` as a still fluid filling `bounds` (`[x0, y0, z0, x1, y1, z1]` in blocks
    /// under `draw`'s pose), as a tank's contents: `minecraft:water`, `minecraft:lava`, or any
    /// fluid with a declared look (`data/<mod>/horizon/fluid/<name>.json`). Components on `stack`
    /// are ignored. Each face tiles the fluid's animated still sprite (`block/water_still`) — or a
    /// flat colour when the look names no sprite — one tile per block, cut at whole-block lines and
    /// keeping each part's place in its tile, with no inset of the box. The tint is the fluid's own
    /// (plain water `0xFF3F76E4`, lava white, or the look's tint defaulting to `0xFF9A9A9A`), never
    /// the biome's water colour, unless `options.argb` replaces it. Sky light stays as `draw.light`;
    /// block light rises to the fluid type's `light_level` (15 for lava). No face is shaded by
    /// direction. Faces are sorted far to near, alpha blended, culled from behind and write depth,
    /// drawn with the block entities before the level's translucent terrain. Returns
    /// [`FluidBoxError::UnsupportedFluid`] for `minecraft:empty` or an unresolved fluid, and
    /// [`FluidBoxError::MissingSprite`] for a fluid with no look or a sprite the loaded resources
    /// lack. A stack of 0 draws nothing and is `Ok` without checking `bounds`; a refusal draws
    /// nothing.
    fn fluid_box(
        &mut self,
        stack: &FluidStack,
        bounds: [f32; 6],
        options: FluidBoxOptions,
    ) -> Result<(), FluidBoxError> {
        unimplemented!("BlockEntityDrawContext::draw_fluid_box")
    }
    /// Draws living entity `entity` standing on the pose's origin under `draw`'s pose, as the
    /// world draws one of its type: the mob in a display cage, a statue, a figure on a stand.
    /// A mod's renderer for the type draws in place of the model, and the layers mods added
    /// follow. It is lit by `draw.light`, or full bright and unshaded under `unlit`. The entity
    /// is not in the level: it has no name tag, shadow, flames, outline or cosmetics, and
    /// `render_living_pre`, `render_living_post`, `render_living_tint` and `render_worn_equipment`
    /// don't hear of it.
    ///
    /// `pose` is how it stands; `None` draws an entity of the level as it is this frame, at this
    /// draw's place, and a new one standing still facing south. With [`keep`](Self::keep) it stands
    /// as it was drawn, so don't keep a moving one.
    fn draw_living(
        &mut self,
        entity: &GuiEntity,
        pose: Option<LivingPose>,
    ) -> Result<(), LivingDrawError> {
        let _ = (entity, pose);
        Err(LivingDrawError::Entity(GuiEntityError::Unavailable))
    }
    /// The pose of the entity being drawn this frame, when one is: its
    /// current and previous position and rotation, for a renderer that
    /// places passengers, mounted blocks or a camera relative to it
    /// ([`EntityTransform::position_at`] and [`EntityTransform::rotation_at`]
    /// resample it at a partial tick). None in a block entity's own draw, and
    /// for a draw with no entity behind it. Poses are stored per server tick
    /// and interpolated by the partial tick; the client does not predict a
    /// custom entity's movement.
    fn entity_transform(&self) -> Option<EntityTransform> {
        unimplemented!("BlockEntityDrawContext::draw_entity_transform")
    }
}
/// What `block_screen_effect_draw` draws with, one per hook call: quads in camera space, in
/// blocks, with `+x` right, `+y` up and the camera at the origin looking down `-z`. It is the
/// space of `ScreenEffectRenderer`'s own quads, whose whole-view quad has corners at `(±1, ±1, -0.5)`,
/// under the first-person hand's projection. Quads draw in the order given, after the level and
/// the hand and before the GUI, alpha-blended with no depth test; give corners in order round the quad.
pub trait CameraDrawContext {
    /// A quad of corners `corners` in solid `argb`. False, with nothing drawn, for a coordinate
    /// that is not finite.
    fn quad(&mut self, corners: [[f32; 3]; 4], argb: u32) -> bool {
        unimplemented!("CameraDrawContext::quad")
    }
    /// A quad of corners `corners` showing sprite `name` of the game's 2D atlas (`block/fire_1`,
    /// `misc/underwater`), with `uv` the texture coordinates of each corner in sprite units (0 to
    /// 1 is the sprite once; beyond that it repeats), every texel multiplied by `argb`. False,
    /// with nothing drawn, when there is no such sprite or a coordinate is not finite.
    fn sprite(&mut self, name: &str, corners: [[f32; 3]; 4], uv: [[f32; 2]; 4], argb: u32) -> bool {
        unimplemented!("CameraDrawContext::sprite")
    }
}
/// Per-view untextured geometry, cleared even without listeners; `usage` reports fixed setup-time limits shared across listeners and depth modes.
pub trait WorldDrawContext {
    /// Draw a retained group once per view, with per-view culling and the batch route rules.
    /// Repeated submissions in one view are ignored. Only visible copies consume its budget.
    /// The shared limit is 16,384 visible copies and 16,384 groups per view. Refusal is atomic.
    /// Shader packs and overlays use the same CPU path as transient model batches.
    /// Retired or foreign groups return [`GroupError::Stale`], even if drawn earlier this view.
    fn draw_instance_group(&mut self, group: InstanceGroupRef) -> Result<(), GroupError> {
        unimplemented!("WorldDrawContext::draw_instance_group")
    }
    /// Submit unlit ARGB world lines atomically. Invalid coordinates or widths,
    /// or a batch exceeding the view's fixed capacity, leave the batch unchanged.
    fn lines(&mut self, lines: &[WorldLine]) -> Result<(), DrawError> {
        unimplemented!("WorldDrawContext::world_draw_lines")
    }
    /// Submit unlit, alpha-blended world quads atomically, using the white atlas texel.
    fn quads(&mut self, quads: &[WorldQuad]) -> Result<(), DrawError> {
        unimplemented!("WorldDrawContext::world_draw_quads")
    }
    /// Submit a beacon's beam atomically, textured and scrolling as a beacon's at this view's
    /// game time, alpha-blended without writing depth. A taller beam than 2048 blocks is cut
    /// there. Its quads count against the same per-view capacity as [`quads`](Self::quads).
    fn beam(&mut self, beam: &WorldBeam) -> Result<(), DrawError> {
        unimplemented!("WorldDrawContext::world_draw_beam")
    }
    /// Submit a line of text atomically, facing the camera as a name tag does, in the game's
    /// font, alpha-blended without writing depth. Its glyph and background quads count against
    /// the same per-view capacity as [`quads`](Self::quads). A scale that is not finite is
    /// refused with [`DrawError::NonFinite`], one that is zero or negative with
    /// [`DrawError::InvalidWidth`].
    fn text(&mut self, text: &WorldText) -> Result<(), DrawError> {
        unimplemented!("WorldDrawContext::world_draw_text")
    }
    /// Submit a retained, pre-laid-out line of text ([`PreparedWorldTextRef`]) atomically at
    /// `placement`, facing the camera as [`text`](Self::text) does without re-running font
    /// layout, bidi shaping, or glyph lookup. Its glyph and background quads count against the
    /// same per-view capacity as [`quads`](Self::quads). Retired, foreign, or
    /// resource-invalidated handles return [`PreparedWorldTextError::Stale`].
    fn prepared_text(
        &mut self,
        text: PreparedWorldTextRef,
        placement: &WorldTextPlacement,
    ) -> Result<(), PreparedWorldTextError> {
        let _ = (text, placement);
        unimplemented!("WorldDrawContext::prepared_text")
    }
    /// Submit world quads drawn by the mod pipeline `pipeline`, atomically: its shader gets each
    /// quad's texture coordinate and colour, and its blend and depth modes apply. The quads
    /// count against the same per-view capacity as [`quads`](Self::quads), and within a stage
    /// they draw after its plain quads and lines, in the order submitted. On `Err`, nothing
    /// from this call is drawn.
    fn pipeline_quads(
        &mut self,
        pipeline: RenderPipelineRef,
        quads: &[PipelineQuad],
    ) -> Result<(), PipelineDrawError> {
        unimplemented!("WorldDrawContext::pipeline_quads")
    }
    /// Draw the mod pipeline `pipeline` once over the whole view, at the current stage, as one
    /// quad of the per-view capacity. It lies on the near plane, so the far plane never cuts it
    /// and it passes a depth test against the world: a shader that marches along its rays stops
    /// them itself, at `pipeline_scene_distance` when its pipeline
    /// [reads the scene depth](crate::RenderPipeline::reads_scene_depth). Its shader gets
    /// `position`, a point on the pixel's ray just past the near plane
    /// (`normalize(input.position - frame.eye)` is the ray), `uv` from 0 to 1 from the top left
    /// and white.
    /// On `Err`, nothing is drawn.
    fn pipeline_screen(&mut self, pipeline: RenderPipelineRef) -> Result<(), PipelineDrawError> {
        unimplemented!("WorldDrawContext::pipeline_screen")
    }
    /// Write `bytes` into `pipeline`'s buffer at place `buffer` among those it registered with
    /// [`RenderPipeline::reads_buffer`](crate::RenderPipeline::reads_buffer) (the first is 0),
    /// from byte `offset`. The rest of the buffer keeps what it held, frame to frame, so write
    /// only what changed. Every write of a frame lands before its first draw, in the order
    /// written; a view writes at most the buffer's size into it. `offset` and the length are
    /// multiples of 4. On `Err`, nothing of this call is written.
    fn write_pipeline_buffer(
        &mut self,
        pipeline: RenderPipelineRef,
        buffer: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<(), PipelineDrawError> {
        unimplemented!("WorldDrawContext::write_pipeline_buffer")
    }
    /// Queued counts and fixed capacities, shared by both depth modes and all listeners.
    /// Capacity is allocated during setup, never grown during submission.
    fn usage(&self) -> WorldDrawUsage {
        unimplemented!("WorldDrawContext::world_draw_usage")
    }
    /// Draw every copy in `instances` of the resolved `model`.
    ///
    /// One batch per model. The engine uploads only the instance records on the opaque
    /// and cutout route, and bakes the same prepared geometry on the CPU when a shader
    /// pack, a copy with an [`Overlay`], a non-white [`ModelInstance::color`], non-zero
    /// [`ModelInstance::hidden_faces`], a translucent model, or a block-state model cannot
    /// take GPU instances. A `shaders/` pack shades opaque standalone CPU copies as block
    /// entities, with the program that shades [`BlockEntityDrawContext::model`]; translucent
    /// copies and block-state models draw through the terrain-model materials (sorted far to
    /// near when translucent).
    /// Tint and colour are `0xAARRGGBB` and light is [`LightCoords`]: all stay in
    /// vanilla's space, and the engine converts them to the frame. A tint's alpha
    /// multiplies only faces that have a tint index, the same as vanilla's model
    /// renderer; `color` multiplies every face after baked colour and `tint`, alpha included,
    /// and an alpha below `0xFF` draws translucent. The view budget is 16,384 copies. Pass at
    /// most that many: a longer list is refused with [`InstanceError::CapacityExceeded`] before
    /// any copy is examined. On wasm the guest pays for the list it passes, because the runtime
    /// lifts the slice before that check. Within the bound, copies outside the frustum
    /// are omitted and do not count. On `Err`, nothing from this call is drawn.
    fn draw_model_instances(
        &mut self,
        model: ModelRef,
        instances: &[ModelInstance],
    ) -> Result<(), InstanceError> {
        let _ = (model, instances);
        unimplemented!("WorldDrawContext::draw_model_instances")
    }
    /// Draw living entity `entity` at a place in the world, as
    /// [`BlockEntityDrawContext::draw_living`] draws one, once per call and view. One out of view is
    /// accepted, draws nothing and doesn't count against [`WORLD_LIVING_LIMIT`]. A shader pack
    /// shades it as an entity of its type. On `Err`, nothing is drawn.
    fn draw_living(
        &mut self,
        entity: &GuiEntity,
        placement: &WorldLiving,
    ) -> Result<(), LivingDrawError> {
        let _ = (entity, placement);
        Err(LivingDrawError::Entity(GuiEntityError::Unavailable))
    }
    /// Supply a per-frame shader-pack uniform declared by a registered [`RenderPipeline`]'s
    /// [`PackBinding`]. True when a kept pipeline declares `name` with the type of `value`, whether
    /// or not a shader pack is active; false, changing nothing, for another name or type.
    fn set_pack_uniform(&mut self, name: &str, value: PackUniformValue) -> bool {
        let _ = (name, value);
        false
    }
    /// Report how the active shader pack (if any) is handling `pipeline` in this view.
    fn pack_override_state(&self, pipeline: RenderPipelineRef) -> PackOverrideState {
        let _ = pipeline;
        PackOverrideState::Inactive
    }
}
