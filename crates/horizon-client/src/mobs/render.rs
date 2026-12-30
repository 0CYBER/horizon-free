//! Mob rendering (`LivingEntityRenderer.submit` and the render layers):
//! variant/baby model and texture selection, setupRotations, per-species
//! scale, and extra layers (sheep wool, spider eyes, drowned/stray outer
//! layers, villager overlays, collars...).
use super::{
    Mob, MobData, ModelNormals, Part, Species,
    anim::{self, Poses},
    living::wrap,
};
use crate::mesher::Vertex;
use horizon_core::geometry::trig::Mth;
use std::borrow::Cow;
use std::f32::consts::PI;

// The invisible body a viewer still sees (`Entity.isInvisibleTo`), beside this file.
#[path = "invisible_body.rs"]
mod invisible_body;
pub use invisible_body::render_seen_invisible;

/// A texture lookup into the shared atlas (name without namespace -> uv rect).
pub type Atlas<'a> = &'a dyn Fn(&str) -> Option<[f32; 4]>;

/// The overlay code of an enchanted armour layer's glint, past the ones
/// `gfx/entity_batch.rs` gives materials (13 is the boat water mask, which
/// draws depth only: armour with 13 vanished; 35 is text pulled toward the
/// camera). It marks the `ARMOR_ENTITY_GLINT_TEXTURING` sample: entity.wgsl
/// transforms the model UV and reads `enchanted_glint_armor`.
pub const ARMOR_GLINT: u32 = 36;
/// Standalone additive armour enchantment foil: draws only the scrolling armour glint where the
/// armour texture is opaque, without drawing the hidden armour material or writing depth/outlines.
pub const ARMOR_GLINT_ONLY: u32 = horizon_client_render::gfx::ARMOR_GLINT_ONLY_OVERLAY;
/// `EquipmentLayerRenderer.renderLayers`'s shader glint as the overlays of the
/// first (base) armour layer and of the trim layer: `renderShaderGlint =
/// hasFoil && !hasTrim` on the base, and the trim layer takes the glint
/// whenever the stack has foil (it is drawn only with a trim).
pub fn armor_glint_overlays(foil: bool, has_trim: bool) -> (u32, u32) {
    (
        if foil && !has_trim { ARMOR_GLINT } else { 0 },
        if foil { ARMOR_GLINT } else { 0 },
    )
}

/// `RenderTypes.breezeWind`: the texture of the breeze's wind layer scrolls
/// by 0.02 of the texture per tick.
pub const BREEZE_WIND_SCROLL: f32 = 0.02;
/// `WindChargeRenderer.xOffset`: the wind charge's texture scrolls by 0.03 of
/// the texture per tick.
pub const WIND_CHARGE_SCROLL: f32 = 0.03;
/// The offset of a scrolling texture: `RenderTypes.breezeWind` takes the
/// texture's age times the speed, modulo one.
pub fn scroll_offset(age: f32, speed: f32) -> f32 {
    (age * speed) % 1.0
}
/// The vertex's U with the scroll: the texture matrix of
/// `RenderTypes.breezeWind` moves the texture under the model, so the U
/// moves by the offset and wraps around the texture.
fn scroll_u(u: f32, scroll: f32) -> f32 {
    if scroll == 0.0 { u } else { (u + scroll) % 1.0 }
}
/// Full sky and block light in a vertex's `light`.
pub const FULL_BRIGHT: u32 = 240 | 240 << 8;
/// How brightly the eyes render type's layers (spiders', endermen's and
/// phantoms' eyes, the breeze's, the creaking's, the copper golem's) shine in
/// HDR output, as `mesher::hdr_tier`.
const EYES_TIER: u8 = crate::mesher::BRIGHT;

/// HDR output: mobs that are light shine by their kind, as blocks do (entity.wgsl
/// hdr_entity_mark); a tier's window lifts only the bright texels of `body`.
pub fn mark_glow(mob: &Mob, body: &mut [Vertex]) {
    let tier = match mob.species() {
        Species::Blaze => crate::mesher::BRIGHT,
        Species::MagmaCube | Species::GlowSquid => crate::mesher::LOW,
        _ => return,
    };
    for vertex in body {
        vertex.layer |= u32::from(tier) << 16;
    }
}

/// Tags quads as drawn by a render type vanilla gives an `OitPipelineSet`
/// (`gfx::OIT_ENTITY`): improved transparency draws them in its stages.
fn mark_oit(quads: &mut [Vertex]) {
    for vertex in quads {
        vertex.layer |= crate::gfx::OIT_ENTITY;
    }
}
/// Whether the species' model is built with `RenderTypes::entityTranslucent`
/// (`Model.renderType`, which `LivingEntityRenderer.getRenderType` uses for the
/// body): the allay, the piglins, the breeze, the vex, the player model and the
/// sulfur cube.
fn translucent_body(m: &Mob) -> bool {
    matches!(
        m.species(),
        Species::Allay
            | Species::Piglin
            | Species::PiglinBrute
            | Species::ZombifiedPiglin
            | Species::Breeze
            | Species::Vex
            | Species::SulfurCube
    ) || avatar(m)
}
/// Whether a layer's render type has an `OitPipelineSet`: `RenderTypes.eyes` and
/// `entityTranslucentEmissive` (the full bright layers), `breezeWind`, and
/// `entityTranslucent` (the slime's outer cube, the sulfur cube's inner cube
/// and the horse's markings).
fn translucent_layer(m: &Mob, layer: &Layer) -> bool {
    layer.full_bright
        || layer.model == "breeze#wind"
        || layer.model == "slime#outer"
        || matches!(m.species(), Species::SulfurCube)
        || layer.texture.starts_with("entity/horse/horse_markings")
}

thread_local! {
    /// Whether this thread draws a mob around its own feet ([`away_from_camera`]).
    static AWAY_FROM_CAMERA: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the camera of this thread's draw is not where the view is ([`away_from_camera`]).
pub fn is_away_from_camera() -> bool {
    AWAY_FROM_CAMERA.get()
}

/// Runs `draw`, whose camera is the mob's own feet and not where the view is: the vertices are
/// posed in the world afterwards, so no layer is moved toward the camera.
pub fn away_from_camera<R>(draw: impl FnOnce() -> R) -> R {
    /// Puts the previous value back, even if `draw` panics.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            AWAY_FROM_CAMERA.set(self.0);
        }
    }
    let _restore = Restore(AWAY_FROM_CAMERA.replace(true));
    draw()
}

/// The transform an `EquipmentLayerRenderer` layer draws under: `RenderTypes.armorCutoutNoCull`
/// and `armorTrim` are `LayeringTransform.VIEW_OFFSET_Z_LAYERING`, which in the world
/// (`ProjectionType.PERSPECTIVE`) scales by 4095/4096 about the camera, `base`'s origin. The
/// horse armour's body is no larger than the horse's own (both inflated 0.05), so without it
/// the markings, drawn after every opaque layer with improved transparency on, tie with the
/// armour and cover it. A screen's preview keeps its transform, and so does a mob drawn
/// [`away_from_camera`], whose origin is the mob's feet: with improved transparency on, such a
/// horse's markings can still cover its armour.
fn layer_base(layer: &Layer, base: glam::Mat4) -> glam::Mat4 {
    let equipment = layer.worn.is_some() || layer.texture.starts_with("entity/equipment/");
    if equipment && !super::cem_anim::drawing_in_gui() && !is_away_from_camera() {
        glam::Mat4::from_scale(glam::Vec3::splat(1.0 - 1.0 / 4096.0)) * base
    } else {
        base
    }
}

/// Whether a layer is the eyes render type's (`RenderTypes.eyes`: full bright, no
/// normal, at `EYES_TIER`) on a mob whose other draws are plain: spiders',
/// endermen's, phantoms', the creaking's and the copper golem's. The GPU path
/// poses them as [`super::skin::Skin`] `FLAT` draws when improved transparency
/// is off ([`super::skin::SkinModels::tagged`]).
fn eyes_layer(m: &Mob, layer: &Layer) -> bool {
    layer.full_bright
        && layer.scroll == 0.0
        && matches!(
            m.species(),
            Species::Spider
                | Species::CaveSpider
                | Species::Enderman
                | Species::Phantom
                | Species::Creaking
                | Species::CopperGolem
        )
}

/// One draw of a model with a texture.
pub struct Layer {
    pub model: Cow<'static, str>,
    pub texture: Cow<'static, str>,
    pub color: u32,
    pub full_bright: bool,
    /// `RenderTypes.breezeWind`: the texture scrolls with the entity's age.
    pub scroll: f32,
    /// The slot of what the mob wears that this layer draws (its armour, its body armour), which
    /// a mod's `render_worn_equipment` can hide or tint; None for the mob's own layers.
    pub worn: Option<mod_api::EquipmentRenderSlot>,
}

thread_local! {
    /// What the mods' `render_worn_equipment` left of the worn and held items of the entity
    /// being drawn on this thread ([`EquipmentScope`]); everything shown outside one.
    static SHOWN_EQUIPMENT: std::cell::Cell<mod_api::EquipmentRender> =
        const { std::cell::Cell::new(mod_api::EquipmentRender::new()) };
}

/// Draws one entity's worn and held items as a mod's `render_worn_equipment` left them, until
/// it is dropped: its armour and body layers here, and the game's armour, wings, held and head
/// items, read it ([`shown_equipment`]). Draws outside one (a screen's preview of the player)
/// show everything.
#[must_use]
pub struct EquipmentScope(mod_api::EquipmentRender);
impl EquipmentScope {
    /// Shows the entity's equipment as `shown` says until the scope is dropped.
    pub fn enter(shown: mod_api::EquipmentRender) -> Self {
        Self(SHOWN_EQUIPMENT.replace(shown))
    }
}
impl Drop for EquipmentScope {
    fn drop(&mut self) {
        SHOWN_EQUIPMENT.set(self.0);
    }
}
/// How the entity being drawn shows its equipment ([`EquipmentScope`]).
pub fn shown_equipment() -> mod_api::EquipmentRender {
    SHOWN_EQUIPMENT.get()
}

thread_local! {
    /// What the mods' `render_worn_appearance` replaced in the armour of the entity being drawn
    /// on this thread ([`AppearanceScope`]).
    static SHOWN_APPEARANCE: std::cell::RefCell<Option<std::sync::Arc<mod_api::WornAppearance>>> =
        const { std::cell::RefCell::new(None) };
    /// Trimmed stacks an appearance drew, with whether each was on the legs: their sprites are
    /// loaded before the next frame.
    static APPEARANCE_TRIMS: std::cell::RefCell<Vec<(crate::items::ItemStack, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Draws one entity's armour as a mod's `render_worn_appearance` replaced it, until it is
/// dropped. Draws outside one (a screen's preview) show the worn stacks.
#[must_use]
pub struct AppearanceScope(Option<std::sync::Arc<mod_api::WornAppearance>>);
impl AppearanceScope {
    /// Draws the entity's armour as `appearance` says until the scope is dropped.
    pub fn enter(appearance: mod_api::WornAppearance) -> Self {
        Self(SHOWN_APPEARANCE.replace(Some(std::sync::Arc::new(appearance))))
    }
}
impl Drop for AppearanceScope {
    fn drop(&mut self) {
        SHOWN_APPEARANCE.set(self.0.take());
    }
}
/// What the entity being drawn has replaced in its armour ([`AppearanceScope`]).
pub fn shown_appearance() -> Option<std::sync::Arc<mod_api::WornAppearance>> {
    SHOWN_APPEARANCE.with_borrow(Clone::clone)
}

/// The stack armour slot `slot` (0 head, 1 chest, 2 legs, 3 feet) is drawn from: `worn`, or a
/// copy with what the entity's appearance replaces. Drawing only; `worn` is never written.
pub fn drawn_armor(
    slot: usize,
    worn: &crate::items::ItemStack,
) -> std::borrow::Cow<'_, crate::items::ItemStack> {
    use mod_api::EquipmentRenderSlot as Worn;
    let Some(appearance) = shown_appearance() else {
        return std::borrow::Cow::Borrowed(worn);
    };
    let Some(look) = [Worn::Head, Worn::Chest, Worn::Legs, Worn::Feet]
        .get(slot)
        .and_then(|&slot| appearance.slot(slot))
        .filter(|look| !look.is_empty())
    else {
        return std::borrow::Cow::Borrowed(worn);
    };
    let mut drawn = match &look.item {
        Some(id) => {
            let mut drawn = crate::items::ItemStack::new(id, 1);
            if let Some(data) = worn.extra.as_ref() {
                if !data.enchantments.is_empty() {
                    drawn.data_mut().enchantments = data.enchantments.clone();
                }
                for id in [
                    "minecraft:enchantment_glint_override",
                    "!minecraft:enchantment_glint_override",
                ] {
                    if let Some(tag) = data.other(id) {
                        drawn.data_mut().set_other(id, Some(tag.clone()));
                    }
                }
            }
            drawn
        }
        None => worn.clone(),
    };
    if let Some(dye) = look.dye {
        drawn.data_mut().dyed_color = Some(dye as i32);
    }
    if let Some(trim) = &look.trim {
        drawn.data_mut().trim = Some((trim.material.as_str().into(), trim.pattern.as_str().into()));
    }
    if drawn.extra.as_ref().is_some_and(|data| data.trim.is_some()) {
        APPEARANCE_TRIMS.with_borrow_mut(|wanted| {
            let legs = slot == 2;
            if !wanted
                .iter()
                .any(|(stack, on_legs)| *on_legs == legs && *stack == drawn)
            {
                wanted.push((drawn.clone(), legs));
            }
        });
    }
    std::borrow::Cow::Owned(drawn)
}

/// The trimmed stacks appearances drew since the last call.
pub fn take_appearance_trims() -> Vec<(crate::items::ItemStack, bool)> {
    APPEARANCE_TRIMS.take()
}

thread_local! {
    /// The tint a mod's `render_living_pre` gave the model of the entity being drawn on this
    /// thread ([`ModelTintScope`]), as `body_color` packs colours; white outside one.
    static MODEL_TINT: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

/// Multiplies the body colour ([`body_color`]) of the entity being drawn by a mod's tint until it
/// is dropped: its own model, not its armour, held items or other layers.
#[must_use]
pub struct ModelTintScope(u32);
impl ModelTintScope {
    /// Tints the entity's own model by `argb` (`0xAARRGGBB`) until the scope is dropped. An alpha
    /// below 255 draws the model translucent, as an invisible teammate's is.
    pub fn enter(argb: u32) -> Self {
        let (a, r, g, b) = (
            argb >> 24,
            (argb >> 16) & 255,
            (argb >> 8) & 255,
            argb & 255,
        );
        Self(MODEL_TINT.replace(a << 24 | b << 16 | g << 8 | r))
    }
}
impl Drop for ModelTintScope {
    fn drop(&mut self) {
        MODEL_TINT.set(self.0);
    }
}

/// `ARGB.multiply` of two colours packed alike: each channel `a * b / 255`.
fn multiply_color(a: u32, b: u32) -> u32 {
    (0..4).fold(0, |out, i| {
        let shift = i * 8;
        let channel = ((a >> shift) & 255) * ((b >> shift) & 255) / 255;
        out | channel << shift
    })
}

struct ModelPosedContext {
    context: std::sync::Arc<horizon_world::native_load_context::LoopContext>,
    entity_id_override: Option<u32>,
    body: Option<AcceptedBody>,
}

struct AcceptedBody {
    id: u32,
    alpha: f32,
    model: std::sync::Arc<Part>,
    poses: anim::PooledPoses,
}

thread_local! {
    /// Active `LoopContext` and optional entity-id override for `living_model_posed` hooks fired
    /// while posing living models on this thread ([`ModelPosedScope`]).
    static MODEL_POSED_SCOPE: std::cell::RefCell<Option<ModelPosedContext>> =
        const { std::cell::RefCell::new(None) };
}

/// Scope during which posed living models fire `living_model_posed` with the active client
/// `LoopContext` and optional entity-id override (for this window's own player model, whose
/// synthetic `Mob` carries id 0).
#[must_use]
pub struct ModelPosedScope(Option<ModelPosedContext>);

impl ModelPosedScope {
    /// Enables `living_model_posed` dispatch on this thread until the scope is dropped.
    pub fn enter(
        context: std::sync::Arc<horizon_world::native_load_context::LoopContext>,
        entity_id_override: Option<u32>,
    ) -> Self {
        let prev = MODEL_POSED_SCOPE.replace(Some(ModelPosedContext {
            context,
            entity_id_override,
            body: None,
        }));
        Self(prev)
    }
}

impl Drop for ModelPosedScope {
    fn drop(&mut self) {
        MODEL_POSED_SCOPE.replace(self.0.take());
    }
}

/// Hook point for native mods (declared in `hooks/render_living_model_posed.rs`): fired at the end of
/// a living model's posing with the client's [`LoopContext`](mod_api::LoopContext).
#[inline(never)]
pub fn native_living_model_posed(
    context: &horizon_world::native_load_context::LoopContext,
    entity: &mod_api::EntityRenderState,
    layer: &str,
    model: &mut mod_api::FrameModelPoseEdit,
) {
    if !mod_api::__private::listened(mod_api::HookId::LivingModelPosed) {
        return;
    }
    mod_api::dispatch_living_model_posed(
        &horizon_client_render::api_context::LoopReader(context).context(),
        entity,
        layer,
        model,
    );
}

/// The pose `m` interpolates between this frame, beside its render state: its current and
/// previous position and rotation, for `BlockEntityDrawContext::entity_transform`.
pub fn entity_transform(m: &Mob) -> mod_api::EntityTransform {
    mod_api::EntityTransform::new(
        [m.position.x, m.position.y, m.position.z],
        [m.previous.x, m.previous.y, m.previous.z],
        [m.yaw, m.head_pitch],
        Some([m.previous_yaw, m.previous_head_pitch]),
    )
}

/// The frame of `m` at `partial` an entity renderer, layer, or `living_model_posed` listener
/// reads, told as entity `id`: `LivingEntityRenderer.extractRenderState`'s
/// `LivingEntityRenderState`.
pub fn entity_render_state(m: &Mob, id: u32, partial: f32) -> mod_api::EntityRenderState {
    let body_rot = anim::body_rot(m, partial);
    let pose = anim::state(m, partial);
    // `isEntityUpsideDown` turns the head's angles over with the body.
    let upside_down = anim::upside_down(m);
    let flip = if upside_down { -1.0 } else { 1.0 };
    let baby = m.is_baby();
    let living = mod_api::__private::built::LivingRenderState {
        body_rot,
        y_rot: pose.y_rot * flip,
        x_rot: pose.x_rot * flip,
        death_time: if m.death_time > 0 {
            m.death_time as f32 + partial
        } else {
            0.0
        },
        walk_animation_pos: pose.pos,
        walk_animation_speed: pose.speed,
        scale: m.model_scale(),
        age_scale: if baby { 0.5 } else { 1.0 },
        is_upside_down: upside_down,
        is_baby: baby,
        is_in_water: m.fluids.in_water,
        has_red_overlay: red_overlay(m),
        pose: m.pose(),
        // A sleeping villager, or a player or mannequin lying in a bed, as the model lays it.
        bed_orientation: (m.species() == Species::Villager || avatar(m))
            .then(|| super::villager::bed_orientation(m))
            .flatten(),
    };
    mod_api::__private::built::EntityRenderState {
        id,
        partial,
        age: pose.age,
        yaw: m.previous_yaw + super::living::wrap(m.yaw - m.previous_yaw) * partial,
        pitch: pose.x_rot,
        living: Some(living.into()),
        item: None,
        values: Default::default(),
    }
    .into()
}

fn layer_location_name(model_key: &str) -> Cow<'_, str> {
    let key = cem_key(model_key);
    if key.contains(':') {
        Cow::Borrowed(key)
    } else {
        interned(format_args!("minecraft:{key}"))
    }
}

fn build_pose_edit(part: &Part, poses: &Poses) -> mod_api::FrameModelPoseEdit {
    fn walk(
        p: &Part,
        poses: &Poses,
        out: &mut Vec<(String, mod_api::PartPose, mod_api::PartPose)>,
    ) {
        if !out.iter().any(|(name, _, _)| name == &p.name) {
            let current = poses.pose_of(&p.name).unwrap_or(p.pose);
            out.push((
                p.name.clone(),
                mod_api::PartPose::from_array(current),
                mod_api::PartPose::from_array(p.pose),
            ));
        }
        for child in &p.children {
            walk(child, poses, out);
        }
    }
    let mut out = Vec::new();
    walk(part, poses, &mut out);
    mod_api::FrameModelPoseEdit::new(out)
}

pub fn fire_living_model_posed(
    m: &Mob,
    alpha: f32,
    model_key: &str,
    part: &Part,
    poses: &mut Poses,
) {
    if !mod_api::__private::listened(mod_api::HookId::LivingModelPosed) {
        return;
    }
    let Some((context, id_override)) = MODEL_POSED_SCOPE.with_borrow(|scope| {
        scope
            .as_ref()
            .map(|s| (s.context.clone(), s.entity_id_override))
    }) else {
        return;
    };
    let id = id_override.unwrap_or(m.id);
    let entity = entity_render_state(m, id, alpha);
    let layer = layer_location_name(model_key);
    let mut edit = build_pose_edit(part, poses);
    native_living_model_posed(&context, &entity, &layer, &mut edit);
    if edit.is_modified() {
        for (name, pose) in edit.edited() {
            if pose.is_finite() && poses.has(name) {
                *poses.get(name) = pose.to_array();
            }
        }
    }
}
/// A vertex colour (RGBA8, red in the low byte) times a mod's tint `rgb` (`0xRRGGBB`), each
/// channel times the tint's over 255; the alpha stays.
pub fn tinted(color: u32, rgb: u32) -> u32 {
    if rgb & 0xFF_FFFF == 0xFF_FFFF {
        return color;
    }
    let channel = |c: u32, t: u32| (c & 0xFF) * (t & 0xFF) / 255;
    color & 0xFF00_0000
        | channel(color >> 16, rgb) << 16
        | channel(color >> 8, rgb >> 8) << 8
        | channel(color, rgb >> 16)
}
/// [`tinted`] on every vertex of a slot's draws.
pub fn tint_vertices(vertices: &mut [Vertex], rgb: u32) {
    if rgb & 0xFF_FFFF != 0xFF_FFFF {
        for v in vertices {
            v.color = tinted(v.color, rgb);
        }
    }
}
/// One draw of `slot` in `color` with `overlay`, its base or its trim (`part`), as `shown` lets
/// it be drawn: None when it is hidden, else its colour tinted and its overlay without the
/// armour glint when the glint is hidden.
pub fn shown_draw(
    shown: &mod_api::EquipmentRender,
    slot: mod_api::EquipmentRenderSlot,
    part: mod_api::EquipmentRenderPart,
    color: u32,
    overlay: u32,
) -> Option<(u32, u32)> {
    if shown.hides(slot, part) {
        return None;
    }
    let overlay =
        if overlay == ARMOR_GLINT && shown.hides(slot, mod_api::EquipmentRenderPart::Glint) {
            0
        } else {
            overlay
        };
    Some((tinted(color, shown.tint_color(slot)), overlay))
}
/// DyeColor.getTextureDiffuseColor (RGB).
pub const DYE: [u32; 16] = [
    0xF9FFFE, 0xF9801D, 0xC74EBD, 0x3AB3DA, 0xFED83D, 0x80C71F, 0xF38BAA, 0x474F52, 0x9D9D97,
    0x169C9C, 0x8932B8, 0x3C44AA, 0x835432, 0x5E7C16, 0xB02E26, 0x1D1D21,
];
pub const DYE_NAMES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];
/// ABGR vertex colour from an RGB value.
pub fn abgr(rgb: u32) -> u32 {
    let (r, g, b) = ((rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255);
    0xFF00_0000 | b << 16 | g << 8 | r
}

/// `EquipmentLayerRenderer.getColorForLayer`: a dyeable layer takes the
/// stack's dye colour (`minecraft:dyed_color`), the colour it has when
/// undyed otherwise; a layer that is not dyeable is not tinted. `undyed` is
/// `None` for a layer that is not dyeable, else its `color_when_undyed`
/// (`ARGB.opaque`), 0 when the asset gives none. 0: the layer is not drawn
/// (`renderLayers` skips colour 0), as a dyeable layer with no colour when
/// undyed on an undyed stack (wolf armour's `armadillo_scute_overlay`).
pub fn armor_tint(undyed: Option<u32>, stack: Option<&crate::items::ItemStack>) -> u32 {
    let Some(undyed) = undyed else {
        return 0xFFFF_FFFF;
    };
    match stack
        .and_then(|s| s.extra.as_ref())
        .and_then(|e| e.dyed_color)
    {
        Some(dyed) => abgr(dyed as u32),
        None if undyed == 0 => 0,
        None => abgr(undyed),
    }
}
pub use crate::pack_palette::{diffuse as dye, sheep_wool as sheep_wool_rgb};
/// `ColorLerper.getLerpedColor(ColorLerper.Type.SHEEP, ageInTicks)`: the 16
/// wool colours in DyeColor order, one per 25 ticks, lerped in between. The
/// colour a `jeb_` sheep's wool takes.
pub fn jeb_wool_rgb(age: f32) -> u32 {
    // ageInTicks is the tick count plus the partial tick: never negative.
    let i = age.floor();
    let ticks = i as u64;
    let j = ticks / 25;
    let f = ((ticks % 25) as f32 + (age - i)) / 25.0;
    let lo = sheep_wool_rgb((j % 16) as u8);
    let hi = sheep_wool_rgb(((j + 1) % 16) as u8);
    let mix = |shift: u32| {
        let (lo, hi) = ((lo >> shift & 255) as f32, (hi >> shift & 255) as f32);
        ((lo + (hi - lo) * f) as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}
macro_rules! vanilla_villager_types {
    ($($name:literal),+ $(,)?) => {
        pub const VILLAGER_TYPES: [&str; 7] = [$($name),+];
        pub(super) const VILLAGER_TYPE_IDS: [&str; VILLAGER_TYPES.len()] =
            [$(concat!("minecraft:", $name)),+];
    };
}
vanilla_villager_types!(
    "plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga"
);
fn baby_or<'a>(
    m: &Mob,
    adult: impl Into<Cow<'a, str>>,
    baby: impl Into<Cow<'a, str>>,
) -> Cow<'a, str> {
    let baby = baby.into();
    if m.is_baby() && m.kind.layer(&baby).is_some() {
        baby
    } else {
        adult.into()
    }
}
#[path = "villager_client.rs"]
pub mod villager_client;
use villager_client::interned;

/// `AvatarRenderer` entities: a mannequin draws exactly like a player —
/// the player model, its resolved skin and the same scale.
pub fn avatar(m: &Mob) -> bool {
    matches!(&*m.kind.id, "minecraft:player" | "minecraft:mannequin")
}
/// `AvatarRenderer.shouldRenderLayers`: a spectating player or mannequin
/// draws no layers at all (armour, held items, head item, cape, wings,
/// parrots, ears, stuck arrows), only its translucent head.
pub fn layers_shown(m: &Mob) -> bool {
    !(avatar(m) && m.extra.spectator)
}
/// The model layer key and texture for the mob's body.
pub fn body<'a>(m: &'a Mob) -> (Cow<'static, str>, Cow<'a, str>) {
    use Species as S;
    let baby = m.is_baby();
    let b = |s: &'static str| -> Cow<'static, str> {
        if baby {
            interned(format_args!("{s}_baby"))
        } else {
            Cow::Borrowed(s)
        }
    };
    let b_ref = |s: &'a str| -> Cow<'a, str> {
        if baby {
            interned(format_args!("{s}_baby"))
        } else {
            Cow::Borrowed(s)
        }
    };
    if avatar(m) {
        // AvatarRenderer: PlayerModel's slim layer for a slim skin.
        return (
            if m.slim { "player_slim#main" } else { "main" }.into(),
            m.skin.as_deref().unwrap_or(&m.kind.texture).into(),
        );
    }
    match m.species() {
        S::Llama => (
            baby_or(m, "llama#main", "llama_baby#main"),
            super::llama::texture(m).into(),
        ),
        S::TraderLlama => (
            baby_or(m, "trader_llama#main", "trader_llama_baby#main"),
            super::llama::texture(m).into(),
        ),
        s if super::equine::is_equine(s) => {
            let (adult, child) = match s {
                S::Horse => ("horse#main", "horse_baby#main"),
                S::Donkey => ("donkey#main", "donkey_baby#main"),
                S::Mule => ("mule#main", "mule_baby#main"),
                S::SkeletonHorse => ("skeleton_horse#main", "skeleton_horse_baby#main"),
                S::Camel | S::CamelHusk => ("camel#main", "camel_baby#main"),
                _ => ("zombie_horse#main", "zombie_horse_baby#main"),
            };
            (baby_or(m, adult, child), super::equine::texture(m).into())
        }
        S::Wolf => (
            baby_or(m, "wolf#main", "wolf_baby#main"),
            super::tame::texture(m).into(),
        ),
        S::Panda => (
            baby_or(m, "panda#main", "panda_baby#main"),
            super::panda::texture(m).into(),
        ),
        S::HappyGhast => (
            baby_or(m, "happy_ghast#main", "happy_ghast_baby#main"),
            if baby {
                "entity/ghast/happy_ghast_baby".into()
            } else {
                "entity/ghast/happy_ghast".into()
            },
        ),
        S::Nautilus | S::ZombieNautilus => (
            super::nautilus::model(m).into(),
            super::nautilus::texture(m).into(),
        ),
        S::SulfurCube => {
            let (model, texture) = super::sulfur_cube::body(m);
            (model.into(), texture.into())
        }
        S::Sniffer => (
            baby_or(m, "sniffer#main", "sniffer_baby#main"),
            if baby {
                "entity/sniffer/snifflet".into()
            } else {
                "entity/sniffer/sniffer".into()
            },
        ),
        S::Shulker => ("shulker#main".into(), super::shulker::texture(m).into()),
        S::Vex => ("vex#main".into(), super::vex::texture(m).into()),
        S::Wither => ("wither#main".into(), super::wither::texture(m).into()),
        S::Ghast => (
            "ghast#main".into(),
            if m.extra.flag {
                "entity/ghast/ghast_shooting".into()
            } else {
                "entity/ghast/ghast".into()
            },
        ),
        S::Cat => (
            baby_or(m, "cat#main", "cat_baby#main"),
            super::tame::cat_texture(m).into(),
        ),
        // FrogRenderer.extractRenderState: the entry's `asset_id`.
        S::Frog => (
            "frog#main".into(),
            match (super::finalize::variant_look(m), m.extra.variant) {
                (Some(look), _) => look.texture(false, 0),
                (None, 1) => "entity/frog/frog_warm",
                (None, 2) => "entity/frog/frog_cold",
                (None, _) => "entity/frog/frog_temperate",
            }
            .into(),
        ),
        // RabbitRenderer.getTextureLocation: the Toast name tag, else the
        // variant (the killer bunny's id is 99).
        S::Rabbit => {
            let tex = if m.custom_name.as_deref() == Some("Toast") {
                if baby {
                    "entity/rabbit/rabbit_toast_baby"
                } else {
                    "entity/rabbit/rabbit_toast"
                }
            } else {
                match (m.extra.variant, baby) {
                    (1, true) => "entity/rabbit/rabbit_white_baby",
                    (1, false) => "entity/rabbit/rabbit_white",
                    (2, true) => "entity/rabbit/rabbit_black_baby",
                    (2, false) => "entity/rabbit/rabbit_black",
                    (3, true) => "entity/rabbit/rabbit_white_splotched_baby",
                    (3, false) => "entity/rabbit/rabbit_white_splotched",
                    (4, true) => "entity/rabbit/rabbit_gold_baby",
                    (4, false) => "entity/rabbit/rabbit_gold",
                    (5, true) => "entity/rabbit/rabbit_salt_baby",
                    (5, false) => "entity/rabbit/rabbit_salt",
                    (99, true) => "entity/rabbit/rabbit_caerbannog_baby",
                    (99, false) => "entity/rabbit/rabbit_caerbannog",
                    (_, true) => "entity/rabbit/rabbit_brown_baby",
                    (_, false) => "entity/rabbit/rabbit_brown",
                }
            };
            (baby_or(m, "rabbit#main", "rabbit_baby#main"), tex.into())
        }
        // ParrotRenderer.getVariantTexture.
        S::Parrot => {
            const PARROTS: [&str; 5] = [
                "entity/parrot/parrot_red_blue",
                "entity/parrot/parrot_blue",
                "entity/parrot/parrot_green",
                "entity/parrot/parrot_yellow_blue",
                "entity/parrot/parrot_grey",
            ];
            (
                m.kind.model_name().into(),
                PARROTS[usize::from(m.extra.variant).min(4)].into(),
            )
        }
        // AxolotlRenderer.getTextureLocation.
        S::Axolotl => {
            const ADULT: [&str; 5] = [
                "entity/axolotl/axolotl_lucy",
                "entity/axolotl/axolotl_wild",
                "entity/axolotl/axolotl_gold",
                "entity/axolotl/axolotl_cyan",
                "entity/axolotl/axolotl_blue",
            ];
            const BABY: [&str; 5] = [
                "entity/axolotl/axolotl_lucy_baby",
                "entity/axolotl/axolotl_wild_baby",
                "entity/axolotl/axolotl_gold_baby",
                "entity/axolotl/axolotl_cyan_baby",
                "entity/axolotl/axolotl_blue_baby",
            ];
            let i = usize::from(m.extra.variant).min(4);
            (
                baby_or(m, "axolotl#main", "axolotl_baby#main"),
                if baby { BABY[i] } else { ADULT[i] }.into(),
            )
        }
        // SalmonRenderer.submit: the model of the salmon's size.
        S::Salmon => {
            let model = match m.extra.variant {
                0 => "salmon_small#main",
                2 => "salmon_large#main",
                _ => "salmon#main",
            };
            (model.into(), "entity/fish/salmon".into())
        }
        // The baby models and textures of AgeableMobRenderer's other
        // subclasses.
        S::Goat => (
            baby_or(m, "goat#main", "goat_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::PolarBear => (
            baby_or(m, "polar_bear#main", "polar_bear_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::Ocelot => (
            baby_or(m, "ocelot#main", "ocelot_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::Turtle => (
            baby_or(m, "turtle#main", "turtle_baby#main"),
            b_ref(&m.kind.texture),
        ),
        S::Armadillo => (
            baby_or(m, "armadillo#main", "armadillo_baby#main"),
            b_ref(&m.kind.texture),
        ),
        // FoxRenderer.getTextureLocation: snow variant, sleeping, baby.
        S::Fox => (
            baby_or(m, "fox#main", "fox_baby#main"),
            match (
                m.extra.variant != 0,
                super::fox::flag(m, super::fox::SLEEPING),
                baby,
            ) {
                (false, false, false) => "entity/fox/fox",
                (false, false, true) => "entity/fox/fox_baby",
                (false, true, false) => "entity/fox/fox_sleep",
                (false, true, true) => "entity/fox/fox_sleep_baby",
                (true, false, false) => "entity/fox/fox_snow",
                (true, false, true) => "entity/fox/fox_snow_baby",
                (true, true, false) => "entity/fox/fox_snow_sleep",
                (true, true, true) => "entity/fox/fox_snow_sleep_baby",
            }
            .into(),
        ),
        // PigRenderer.submit and getTextureLocation: the entry's model type
        // (the babies share one) and its `asset_id` or `baby_asset_id`.
        S::Pig => {
            let look = super::finalize::variant_look(m);
            let cold = look.map_or(m.extra.variant == 2, |l| l.model == "cold");
            let model = if baby {
                "pig_baby#main".into()
            } else if cold {
                "cold_pig#main".into()
            } else {
                "pig#main".into()
            };
            if let Some(look) = look {
                return (model, look.texture(baby, 0).into());
            }
            let tex = match (m.extra.variant, baby) {
                (1, true) => "entity/pig/pig_warm_baby",
                (1, false) => "entity/pig/pig_warm",
                (2, true) => "entity/pig/pig_cold_baby",
                (2, false) => "entity/pig/pig_cold",
                (_, true) => "entity/pig/pig_temperate_baby",
                (_, false) => "entity/pig/pig_temperate",
            };
            (model, tex.into())
        }
        // CowRenderer: the model pair of the entry's model type, its textures.
        S::Cow => {
            let look = super::finalize::variant_look(m);
            let climate = match look.map(|l| l.model) {
                Some("warm") => 1,
                Some("cold") => 2,
                Some(_) => 0,
                None => m.extra.variant,
            };
            let model = match (climate, baby) {
                (1, false) => "warm_cow#main",
                (1, true) => "warm_cow_baby#main",
                (2, false) => "cold_cow#main",
                (2, true) => "cold_cow_baby#main",
                (_, true) => "cow_baby#main",
                _ => "cow#main",
            };
            if let Some(look) = look {
                return (model.into(), look.texture(baby, 0).into());
            }
            let tex = match (m.extra.variant, baby) {
                (1, true) => "entity/cow/cow_warm_baby",
                (1, false) => "entity/cow/cow_warm",
                (2, true) => "entity/cow/cow_cold_baby",
                (2, false) => "entity/cow/cow_cold",
                (_, true) => "entity/cow/cow_temperate_baby",
                (_, false) => "entity/cow/cow_temperate",
            };
            (model.into(), tex.into())
        }
        S::Mooshroom => (
            baby_or(m, "mooshroom#main", "mooshroom_baby#main"),
            b(if m.extra.variant == 1 {
                "entity/cow/mooshroom_brown"
            } else {
                "entity/cow/mooshroom_red"
            }),
        ),
        // ChickenRenderer: as the pig's.
        S::Chicken => {
            let look = super::finalize::variant_look(m);
            let cold = look.map_or(m.extra.variant == 2, |l| l.model == "cold");
            let model = if baby {
                "chicken_baby#main"
            } else if cold {
                "cold_chicken#main"
            } else {
                "chicken#main"
            };
            if let Some(look) = look {
                return (model.into(), look.texture(baby, 0).into());
            }
            let tex = match (m.extra.variant, baby) {
                (1, true) => "entity/chicken/chicken_warm_baby",
                (1, false) => "entity/chicken/chicken_warm",
                (2, true) => "entity/chicken/chicken_cold_baby",
                (2, false) => "entity/chicken/chicken_cold",
                (_, true) => "entity/chicken/chicken_temperate_baby",
                (_, false) => "entity/chicken/chicken_temperate",
            };
            (model.into(), tex.into())
        }
        S::Sheep => (
            baby_or(m, "sheep#main", "sheep_baby#main"),
            b("entity/sheep/sheep"),
        ),
        S::Zombie => (
            baby_or(m, "zombie#main", "zombie_baby#main"),
            b("entity/zombie/zombie"),
        ),
        S::Husk => (
            baby_or(m, "husk#main", "husk_baby#main"),
            b("entity/zombie/husk"),
        ),
        S::Drowned => (
            baby_or(m, "drowned#main", "drowned_baby#main"),
            b("entity/zombie/drowned"),
        ),
        S::Frostbite => (
            baby_or(m, "frostbite#main", "frostbite_baby#main"),
            b("entity/zombie/frostbite"),
        ),
        S::ZombieVillager => (
            baby_or(m, "zombie_villager#main", "zombie_villager_baby#main"),
            b("entity/zombie_villager/zombie_villager"),
        ),
        S::Villager => (
            baby_or(m, "villager#main", "villager_baby#main"),
            b("entity/villager/villager"),
        ),
        S::Piglin => (
            baby_or(m, "piglin#main", "piglin_baby#main"),
            b("entity/piglin/piglin"),
        ),
        S::ZombifiedPiglin => (
            baby_or(m, "zombified_piglin#main", "zombified_piglin_baby#main"),
            b("entity/piglin/zombified_piglin"),
        ),
        S::Hoglin => (
            baby_or(m, "hoglin#main", "hoglin_baby#main"),
            b("entity/hoglin/hoglin"),
        ),
        S::Zoglin => (
            baby_or(m, "zoglin#main", "zoglin_baby#main"),
            b("entity/hoglin/zoglin"),
        ),
        S::Strider => (
            baby_or(m, "strider#main", "strider_baby#main"),
            b(if m.extra.flag {
                "entity/strider/strider_cold"
            } else {
                "entity/strider/strider"
            }),
        ),
        // BeeRenderer.getTextureLocation: angry, carrying nectar, or both.
        S::Bee => {
            let angry = super::bee::get(m).is_some_and(|b| b.anger_end > 0);
            let nectar = super::bee::has_nectar(m);
            let texture = match (angry, nectar) {
                (true, true) => "entity/bee/bee_angry_nectar",
                (true, false) => "entity/bee/bee_angry",
                (false, true) => "entity/bee/bee_nectar",
                (false, false) => "entity/bee/bee",
            };
            let layer = baby_or(m, "bee#main", "bee_baby#main");
            let texture = if layer.starts_with("bee_baby") {
                b(texture)
            } else {
                texture.into()
            };
            (layer, texture)
        }
        S::Squid => (
            baby_or(m, "squid#main", "squid_baby#main"),
            b("entity/squid/squid"),
        ),
        S::GlowSquid => (
            baby_or(m, "glow_squid#main", "glow_squid_baby#main"),
            b("entity/squid/glow_squid"),
        ),
        S::Dolphin => (
            baby_or(m, "dolphin#main", "dolphin_baby#main"),
            b("entity/dolphin/dolphin"),
        ),
        S::Pufferfish => {
            let model = match m.extra.size {
                0 => "pufferfish_small#main",
                1 => "pufferfish_medium#main",
                _ => "pufferfish_big#main",
            };
            (model.into(), "entity/fish/pufferfish".into())
        }
        S::TropicalFish => {
            if m.extra.variant < 6 {
                (
                    "tropical_fish_small#main".into(),
                    "entity/fish/tropical_a".into(),
                )
            } else {
                (
                    "tropical_fish_large#main".into(),
                    "entity/fish/tropical_b".into(),
                )
            }
        }
        // CopperGolemOxidationLevels: the texture of the weathering.
        S::CopperGolem => (
            m.kind.model_name().into(),
            super::copper_golem::texture(m).into(),
        ),
        _ => (m.kind.model_name().into(), m.kind.texture.as_str().into()),
    }
}
/// LivingEntityRenderer.getModelTint (tropical fish base colour), times the tint a mod gave the
/// model ([`ModelTintScope`]).
pub fn body_color(m: &Mob, alpha: f32) -> u32 {
    let color = vanilla_body_color(m, alpha);
    match MODEL_TINT.get() {
        u32::MAX => color,
        tint => multiply_color(color, tint),
    }
}

/// `forceTransparent`'s body colour: [`body_color`] at `baseColor` 654311423 (alpha 38), times the
/// tint a mod gave the model.
pub fn translucent_body_color(m: &Mob, alpha: f32) -> u32 {
    let color = (vanilla_body_color(m, alpha) & 0x00FF_FFFF) | 0x2600_0000;
    match MODEL_TINT.get() {
        u32::MAX => color,
        tint => multiply_color(color, tint),
    }
}

fn vanilla_body_color(m: &Mob, alpha: f32) -> u32 {
    match m.species() {
        Species::Wolf => super::tame::tint(m, alpha),
        Species::TropicalFish => abgr(dye(m.extra.variant2 as usize)),
        // LivingEntityRenderer.submit: a spectator is invisible
        // (Player.updateInvisibilityStatus) but not to another spectator or
        // itself, so its body is forced translucent (654311423, alpha 38).
        _ if avatar(m) && m.extra.spectator => 0x26FF_FFFF,
        _ => 0xFFFF_FFFF,
    }
}
/// Extra render layers drawn over the body with the same pose. `age` is the
/// render state's `ageInTicks` (`Mob.age` plus the partial tick); `worn` the
/// game's [`WornArmor`] for the mob ([`humanoid_armor`]).
///
/// `LivingEntityRenderer.submit` runs every layer on an invisible body too; only the layers that
/// check `state.isInvisible` leave it out (`shown` below): `RenderLayer.coloredCutoutModelCopyLayerRender`'s
/// (drowned and stray outer layers, bogged overlay, tropical fish pattern, cat collar),
/// `WolfCollarLayer`, `HorseMarkingLayer`, `IronGolemCrackinessLayer`, `SlimeOuterLayer`, the sheep's
/// wool layers, `VillagerProfessionLayer`, `SulfurCubeInnerLayer` and a `LivingEntityEmissiveLayer`
/// that isn't `alwaysVisible` (the copper golem's eyes). Eyes, saddles, harnesses, armour, the
/// breeze's wind and the llama's carpet keep drawing.
pub fn layers(m: &Mob, age: f32, worn: &WornArmor) -> Vec<Layer> {
    let mut v = Vec::new();
    layers_into(m, age, worn, &mut v);
    v
}

fn layers_into(m: &Mob, age: f32, worn: &WornArmor, v: &mut Vec<Layer>) {
    use Species as S;
    v.clear();
    if avatar(m) {
        return;
    }
    let shown = !m.is_invisible();
    let white = 0xFFFF_FFFF;
    fn push(
        v: &mut Vec<Layer>,
        model: impl Into<Cow<'static, str>>,
        texture: impl Into<Cow<'static, str>>,
        color: u32,
        full_bright: bool,
    ) {
        v.push(Layer {
            model: model.into(),
            texture: texture.into(),
            color,
            full_bright,
            scroll: 0.0,
            worn: None,
        })
    }
    /// `push` for a layer of what the mob wears in its body slot.
    fn push_body(
        v: &mut Vec<Layer>,
        model: impl Into<Cow<'static, str>>,
        texture: impl Into<Cow<'static, str>>,
        color: u32,
    ) {
        push(v, model, texture, color, false);
        if let Some(layer) = v.last_mut() {
            layer.worn = Some(mod_api::EquipmentRenderSlot::Body);
        }
    }
    match m.species() {
        // WolfArmorLayer, then WolfCollarLayer.
        S::Wolf if m.extra.tame => {
            let (model, texture) = if m.is_baby() {
                ("wolf_baby#main", "entity/wolf/wolf_collar_baby")
            } else {
                ("wolf#main", "entity/wolf/wolf_collar")
            };
            // The armor's `wolf_body` layers (the dyed scute overlay too),
            // then the cracks of its damage (`Crackiness.WOLF_ARMOR`).
            if !m.is_baby() {
                body_equipment(m, worn, "wolf_armor#main", v);
            }
            if !m.is_baby() && m.extra.body_id() == Some("minecraft:wolf_armor") {
                let left = (super::WOLF_ARMOR_DURABILITY - m.extra.body_damage()) as f32
                    / super::WOLF_ARMOR_DURABILITY as f32;
                let crack = [(0.32, "high"), (0.69, "medium"), (0.95, "low")]
                    .iter()
                    .find(|(t, _)| left < *t);
                if let Some((_, level)) = crack {
                    push_body(
                        v,
                        "wolf_armor#main",
                        interned(format_args!("entity/wolf/wolf_armor_crackiness_{level}")),
                        white,
                    );
                }
            }
            // `WolfCollarLayer`: `!state.isInvisible`; `WolfArmorLayer` has no such check.
            if shown {
                push(v, model, texture, abgr(dye(m.extra.color as usize)), false);
            }
        }
        // SimpleEquipmentLayer: the harness over the body.
        S::HappyGhast => {
            let harness = m
                .extra
                .body_id()
                .and_then(super::happy_ghast::harness_texture);
            if !m.is_baby()
                && let Some(texture) = &harness
            {
                push_body(v, "happy_ghast_harness#main", texture.clone(), white);
            }
            // RopesLayer: the ropes over a harnessed body while the ghast
            // holds a quad lead (`isLeashHolder`), the baby's model for a baby.
            if harness.is_some() && super::happy_ghast::is_leash_holder(m) {
                let model = if m.is_baby() {
                    "happy_ghast_baby_ropes#main"
                } else {
                    "happy_ghast_ropes#main"
                };
                push(v, model, "entity/ghast/happy_ghast_ropes", white, false);
            }
        }
        // BreezeWindLayer and BreezeEyesLayer. The wind layer's texture
        // scrolls (`RenderTypes.breezeWind`): the offset is taken inside the
        // sprite, so the atlas does not have to wrap.
        S::Breeze => {
            v.push(Layer {
                model: "breeze#wind".into(),
                texture: "entity/breeze/breeze_wind".into(),
                color: white,
                full_bright: false,
                scroll: scroll_offset(age, BREEZE_WIND_SCROLL),
                worn: None,
            });
            push(v, "breeze#eyes", "entity/breeze/breeze_eyes", white, true);
        }
        // LlamaDecorLayer: the body stack's `llama_body` layers on an adult,
        // else the trader's blanket.
        S::Llama | S::TraderLlama => {
            if !m.is_baby() && worn.body.is_some() {
                body_equipment(m, worn, "llama#decor", v);
            } else if let Some((model, texture)) = super::llama::trader_decor(m) {
                push(v, model, texture, white, false);
            }
        }
        // HorseMarkingLayer, the saddle and the horse armour.
        s if super::equine::is_equine(s) => {
            let name = super::equine::model_name(s);
            if shown && let Some(tex) = super::equine::markings(m) {
                let body = if m.is_baby() {
                    interned(format_args!("{name}_baby#main"))
                } else {
                    interned(format_args!("{name}#main"))
                };
                push(v, body, tex, white, false);
            }
            if m.extra.saddled() && !m.is_baby() {
                push(
                    v,
                    interned(format_args!("{name}#saddle")),
                    super::equine::saddle_texture(s),
                    white,
                    false,
                );
            }
            // SimpleEquipmentLayer(HORSE_BODY), with no baby model: the
            // armour's `horse_body` layers (leather's dyed base, then its
            // overlay). UndeadHorseRenderer bakes its own armour layer.
            let layer = match s {
                S::Horse => Some("horse_armor#main"),
                S::ZombieHorse | S::SkeletonHorse => Some("undead_horse_armor#main"),
                _ => None,
            };
            if let Some(layer) = layer
                && !m.is_baby()
            {
                body_equipment(m, worn, layer, v);
            }
        }
        // SimpleEquipmentLayer: pig and strider saddles.
        S::Pig if m.extra.saddled() && !m.is_baby() => push(
            v,
            "pig#saddle",
            "entity/equipment/pig_saddle/saddle",
            white,
            false,
        ),
        S::Strider if m.extra.saddled() && !m.is_baby() => push(
            v,
            "strider#saddle",
            "entity/equipment/strider_saddle/saddle",
            white,
            false,
        ),
        // CatCollarLayer (`coloredCutoutModelCopyLayerRender`).
        S::Cat if m.extra.tame && shown => {
            let (model, texture) = if m.is_baby() {
                ("cat_baby#collar", "entity/cat/cat_collar_baby")
            } else {
                ("cat#collar", "entity/cat/cat_collar")
            };
            push(v, model, texture, abgr(dye(m.extra.color as usize)), false);
        }
        // IronGolemCrackinessLayer.
        S::IronGolem if shown => {
            if let Some(texture) = super::golem::crackiness(m) {
                push(v, "iron_golem#main", texture, white, false);
            }
        }
        // NautilusRenderer: the armour and saddle SimpleEquipmentLayers.
        S::Nautilus | S::ZombieNautilus if !m.is_baby() => {
            body_equipment(m, worn, "nautilus_armor#main", v);
            if m.extra.saddled() {
                push(
                    v,
                    "nautilus#saddle",
                    "entity/equipment/nautilus_saddle/saddle",
                    white,
                    false,
                );
            }
        }
        // SulfurCubeInnerLayer.
        S::SulfurCube => {
            if let Some((model, texture)) = super::sulfur_cube::inner(m) {
                push(v, model, texture, white, false);
            }
        }
        // SlimeOuterLayer: the translucent outer cube.
        S::Slime if shown => push(v, "slime#outer", "entity/slime/slime", white, false),
        // SheepWoolUndercoatLayer has no isSheared guard: a sheared dyed sheep
        // keeps it, while only SheepWoolLayer stops.
        S::Sheep if shown => {
            // MobRenderer.checkMagicName(entity, "jeb_"): an exact custom name.
            let jeb = m.custom_name.as_deref() == Some("jeb_");
            let color = abgr(if jeb {
                jeb_wool_rgb(age)
            } else {
                sheep_wool_rgb(m.extra.color)
            });
            if !m.is_baby() && (jeb || m.extra.color != 0) {
                push(
                    v,
                    "sheep#wool_undercoat",
                    "entity/sheep/sheep_wool_undercoat",
                    color,
                    false,
                );
            }
            // SheepWoolLayer: none once sheared.
            if !m.extra.sheared {
                let (model, texture) = if m.is_baby() {
                    ("sheep_baby#wool", "entity/sheep/sheep_wool_baby")
                } else {
                    ("sheep#wool", "entity/sheep/sheep_wool")
                };
                push(v, model, texture, color, false);
            }
        }
        // CreakingRenderer's emissive eyes layer is `alwaysVisible`.
        S::Creaking if super::creaking::eyes_glowing(m) => push(
            v,
            "creaking#eyes",
            "entity/creaking/creaking_eyes",
            white,
            true,
        ),
        // The copper golem's eyes glow: CopperGolemRenderer's
        // LivingEntityEmissiveLayer (eyes render type) draws on a model baked
        // from ModelLayers.COPPER_GOLEM, the body's, not COPPER_GOLEM_EYES.
        S::CopperGolem if shown => {
            let eyes = super::copper_golem::eye_texture(m);
            push(v, m.kind.model_name(), eyes, white, true);
        }
        S::Spider | S::CaveSpider => push(
            v,
            m.kind.model_name(),
            "entity/spider/spider_eyes",
            white,
            true,
        ),
        S::Enderman => push(
            v,
            "enderman#main",
            "entity/enderman/enderman_eyes",
            white,
            true,
        ),
        S::Phantom => push(
            v,
            "phantom#main",
            "entity/phantom/phantom_eyes",
            white,
            true,
        ),
        S::Drowned if shown => {
            if m.is_baby() {
                push(
                    v,
                    "drowned_baby#outer",
                    "entity/zombie/drowned_outer_layer_baby",
                    white,
                    false,
                );
            } else {
                push(
                    v,
                    "drowned#outer",
                    "entity/zombie/drowned_outer_layer",
                    white,
                    false,
                );
            }
        }
        // `FrostbiteOuterLayer.submit`: the frost shell of an adult, the
        // body's boxes a quarter pixel larger (`ModelLayers.FROSTBITE_OUTER_LAYER`);
        // vanilla registers none for a baby.
        S::Frostbite if shown && !m.is_baby() => push(
            v,
            "frostbite#outer",
            "entity/zombie/frostbite_outer_layer",
            white,
            false,
        ),
        S::Stray if shown => push(
            v,
            "stray#outer",
            "entity/skeleton/stray_overlay",
            white,
            false,
        ),
        S::Bogged if !m.extra.sheared && shown => push(
            v,
            "bogged#outer",
            "entity/skeleton/bogged_overlay",
            white,
            false,
        ),
        S::TropicalFish if shown => {
            // TropicalFishPatternLayer: the pattern tinted with the pattern colour.
            let (model, letter, n) = if m.extra.variant < 6 {
                ("tropical_fish_small#pattern", "a", m.extra.variant + 1)
            } else {
                ("tropical_fish_large#pattern", "b", m.extra.variant - 5)
            };
            push(
                v,
                model,
                interned(format_args!("entity/fish/tropical_{letter}_pattern_{n}")),
                abgr(dye(m.extra.variant3 as usize)),
                false,
            );
        }
        S::Villager | S::ZombieVillager if shown => {
            const VILLAGER_TYPE_ADULT: [&str; 7] = [
                "entity/villager/type/plains",
                "entity/villager/type/desert",
                "entity/villager/type/jungle",
                "entity/villager/type/savanna",
                "entity/villager/type/snow",
                "entity/villager/type/swamp",
                "entity/villager/type/taiga",
            ];
            const VILLAGER_TYPE_BABY: [&str; 7] = [
                "entity/villager/baby/plains",
                "entity/villager/baby/desert",
                "entity/villager/baby/jungle",
                "entity/villager/baby/savanna",
                "entity/villager/baby/snow",
                "entity/villager/baby/swamp",
                "entity/villager/baby/taiga",
            ];
            const ZOMBIE_TYPE_ADULT: [&str; 7] = [
                "entity/zombie_villager/type/plains",
                "entity/zombie_villager/type/desert",
                "entity/zombie_villager/type/jungle",
                "entity/zombie_villager/type/savanna",
                "entity/zombie_villager/type/snow",
                "entity/zombie_villager/type/swamp",
                "entity/zombie_villager/type/taiga",
            ];
            const ZOMBIE_TYPE_BABY: [&str; 7] = [
                "entity/zombie_villager/baby/plains",
                "entity/zombie_villager/baby/desert",
                "entity/zombie_villager/baby/jungle",
                "entity/zombie_villager/baby/savanna",
                "entity/zombie_villager/baby/snow",
                "entity/zombie_villager/baby/swamp",
                "entity/zombie_villager/baby/taiga",
            ];
            const VILLAGER_LEVELS: [&str; 5] = [
                "entity/villager/profession_level/stone",
                "entity/villager/profession_level/iron",
                "entity/villager/profession_level/gold",
                "entity/villager/profession_level/emerald",
                "entity/villager/profession_level/diamond",
            ];
            const ZOMBIE_LEVELS: [&str; 5] = [
                "entity/zombie_villager/profession_level/stone",
                "entity/zombie_villager/profession_level/iron",
                "entity/zombie_villager/profession_level/gold",
                "entity/zombie_villager/profession_level/emerald",
                "entity/zombie_villager/profession_level/diamond",
            ];
            let zombie = m.species() == S::ZombieVillager;
            let baby = m.is_baby();
            let model = match (zombie, baby) {
                (false, false) => "villager#main",
                (false, true) => "villager_baby#main",
                (true, false) => "zombie_villager#main",
                (true, true) => "zombie_villager_baby#main",
            };
            let ti = m.extra.variant as usize % VILLAGER_TYPE_ADULT.len();
            // VillagerProfessionLayer: a baby's type texture is in `baby/`.
            let type_tex = match (zombie, baby) {
                (false, false) => VILLAGER_TYPE_ADULT[ti],
                (false, true) => VILLAGER_TYPE_BABY[ti],
                (true, false) => ZOMBIE_TYPE_ADULT[ti],
                (true, true) => ZOMBIE_TYPE_BABY[ti],
            };
            let texture = m
                .extra
                .villager_type
                .as_deref()
                .and_then(|id| villager_client::type_texture(id, zombie))
                .unwrap_or(Cow::Borrowed(type_tex));
            push(v, model, texture, white, false);
            let nitwit = m.extra.profession.index() == Some(11);
            if !baby && let Some(texture) = villager_client::texture(&m.extra.profession, zombie) {
                push(v, model, texture, white, false);
                if !nitwit {
                    // `LEVEL_LOCATIONS` clamps the level to 1..=5.
                    let li = (m.extra.villager_level.max(1) as usize - 1).min(4);
                    let level_tex = if zombie {
                        ZOMBIE_LEVELS[li]
                    } else {
                        VILLAGER_LEVELS[li]
                    };
                    push(v, model, level_tex, white, false);
                }
            }
        }
        _ => {}
    }
    humanoid_armor(m, worn, v);
}
/// The layers of an equipment asset for one layer type, in order: each
/// (texture, the colour it has when undyed, see [`armor_tint`]).
pub type EquipmentLayers = [(String, Option<u32>)];
/// A mob's worn equipment, resolved by the game from each stack's `equippable`
/// asset and the equipment table — the table's own lists, lent for the frame.
/// A stack without an asset wears no layer at all.
#[derive(Clone, Debug, Default)]
pub struct WornArmor<'a> {
    /// Per slot (`equipment::ARMOR`'s order: head, chest, legs, feet) the
    /// asset's layers in vanilla's layer type for that mob, and its trim.
    pub armor: [Option<WornPiece<'a>>; 4],
    /// Body asset layers (`wolf_body`, `horse_body`, `llama_body`, `nautilus_body`).
    pub body: Option<&'a EquipmentLayers>,
}
/// One armour slot of [`WornArmor`].
#[derive(Clone, Debug, Default)]
pub struct WornPiece<'a> {
    /// The asset's layers for the slot's layer type, in order.
    pub layers: &'a EquipmentLayers,
    /// The atlas sprite of the stack's trim (`TrimTexture::sprite`): none without
    /// a trim, and on a baby's `humanoid_baby` layers.
    pub trim: Option<String>,
}
/// `EquipmentLayerRenderer.renderLayers` for the body slot: each layer of the
/// body stack's asset on `model`, coloured by [`armor_tint`]; a layer whose
/// colour is 0 is skipped.
fn body_equipment(m: &Mob, worn: &WornArmor, model: &'static str, v: &mut Vec<Layer>) {
    let Some(layers) = worn.body else {
        return;
    };
    let stack = m.extra.body_stack();
    for (texture, undyed) in layers {
        let color = armor_tint(*undyed, stack);
        if color == 0 {
            continue;
        }
        v.push(Layer {
            model: model.into(),
            texture: interned(format_args!("{texture}")),
            color,
            full_bright: false,
            scroll: 0.0,
            worn: Some(mod_api::EquipmentRenderSlot::Body),
        });
    }
}
/// `HumanoidArmorLayer`: the armour models of the mob's main model with the
/// equipment layers `worn` resolved (`EquipmentLayerRenderer.renderLayers`):
/// a dyeable layer takes the stack's dye colour, the colour it has when undyed
/// otherwise, and a layer keeps its place in the asset's own order (leather's
/// overlay is its second layer). The trim layer comes after them, untinted.
fn humanoid_armor(m: &Mob, worn: &WornArmor, v: &mut Vec<Layer>) {
    // A player's or mannequin's armour is drawn by the game's armour layers.
    if super::equine::is_equine(m.species()) || avatar(m) {
        return;
    }
    if worn.armor.iter().all(Option::is_none) {
        return;
    }
    let (model, _) = body(m);
    let Some(base) = model.strip_suffix("#main") else {
        return;
    };
    use mod_api::{ArmorLayerSlot, EquipmentRenderSlot as Worn};
    let hidden_stock = super::stock_layer_mask::hidden_stock_layers();
    let slots = [
        ("helmet", Worn::Head, ArmorLayerSlot::Head),
        ("chestplate", Worn::Chest, ArmorLayerSlot::Chest),
        ("leggings", Worn::Legs, ArmorLayerSlot::Legs),
        ("boots", Worn::Feet, ArmorLayerSlot::Feet),
    ];
    for (i, (slot, (layer, part, armor_slot))) in horizon_items::equipment::ARMOR
        .into_iter()
        .zip(slots)
        .enumerate()
    {
        let Some(piece) = &worn.armor[i] else {
            continue;
        };
        let (show_base, show_trim, show_glint) = hidden_stock.armor_visibility(armor_slot);
        if !show_base && !show_trim && !show_glint {
            continue;
        }
        let stack = m.extra.slot_stack(slot).map(|s| drawn_armor(i, s));
        let stack = stack.as_deref();
        let model = interned(format_args!("{base}#{layer}"));
        if show_base {
            for (texture, undyed) in piece.layers {
                let color = armor_tint(*undyed, stack);
                if color == 0 {
                    continue;
                }
                v.push(Layer {
                    model: model.clone(),
                    texture: interned(format_args!("{texture}")),
                    color,
                    full_bright: false,
                    scroll: 0.0,
                    worn: Some(part),
                });
            }
        }
        // `EquipmentLayerRenderer.renderLayers`: the trim over the armour layers,
        // drawn white (`RenderTypes.armorTrim`), with the armour's glint.
        if show_trim && let Some(trim) = &piece.trim {
            v.push(Layer {
                model: model.clone(),
                texture: interned(format_args!("{trim}")),
                color: 0xFFFF_FFFF,
                full_bright: false,
                scroll: 0.0,
                worn: Some(part),
            });
        }
        // A visible, resolved trim can carry the foil. Queue candidate masks after it so
        // the draw loop can fall back if equipment visibility or sprite lookup rejects it.
        if !show_base && show_glint && super::gear::enchanted(m, slot) {
            for (texture, undyed) in piece.layers {
                let color = armor_tint(*undyed, stack);
                if color != 0 {
                    v.push(Layer {
                        model: model.clone(),
                        texture: interned(format_args!("{texture}")),
                        color,
                        full_bright: false,
                        scroll: 0.0,
                        worn: Some(part),
                    });
                }
            }
        }
    }
}
impl super::MobType {
    /// The main model layer key without the namespace.
    pub fn model_key(&self) -> String {
        self.model_name().to_owned()
    }
    /// `model_key` without the copy.
    pub fn model_name(&self) -> &'static str {
        super::species::def(self.species).model
    }
}

/// `EntityRenderer.extractRenderState` samples the world at the interpolated
/// feet. `EntityRenderDispatcher.submit` then translates the model and its
/// effects together, without moving the light probe or the entity's hitbox.
pub struct MobFrame {
    pub feet: glam::DVec3,
    pub(crate) offset: glam::DVec3,
}

impl MobFrame {
    pub fn origin(&self, camera: glam::DVec3) -> glam::DVec3 {
        self.feet - camera + self.offset
    }
}

impl Mob {
    pub fn render_pose(&self, partial: f32) -> MobFrame {
        let offset = match self.species() {
            Species::Enderman if self.extra.flag => enderman_render_offset(self, partial),
            Species::Shulker => super::shulker::render_offset(self, partial),
            _ => glam::DVec3::ZERO,
        };
        MobFrame {
            feet: self.presentation_pose().feet(partial),
            offset,
        }
    }
}

/// The mob's root transform (LivingEntityRenderer.submit + setupRotations).
pub fn base_transform(m: &Mob, alpha: f32, camera: glam::DVec3) -> glam::Mat4 {
    let p = m.render_pose(alpha).origin(camera);
    base_transform_at(m, alpha, glam::Mat4::from_translation(p.as_vec3()))
}
/// `EndermanRenderer.getRenderOffset`: a creepy (angry) enderman is moved by
/// a gaussian 0.02 blocks sideways in x and z every frame. Vanilla draws from
/// the renderer's own random; this one is seeded by the mob and the frame's
/// age, so the body, its carried block and its eyes agree within a frame.
fn enderman_render_offset(m: &Mob, alpha: f32) -> glam::DVec3 {
    use horizon_core::random::{LegacyRandom, RandomSource};
    let frame = (m.age as f32 + alpha).to_bits();
    let mut random = LegacyRandom::new((i64::from(m.id) << 32) ^ i64::from(frame));
    // `0.02 * state.scale`.
    let d = 0.02 * f64::from(m.model_scale());
    let x = random.next_gaussian() * d;
    let z = random.next_gaussian() * d;
    glam::DVec3::new(x, 0.0, z)
}
/// A content type with `baby: true` copying a species with no baby model of its
/// own (`Baby::None`, such as a creeper or skeleton) draws its template's
/// adult model at the species' baby scale (`getAgeScale`). Natural baby models
/// already carry their baby geometry, and sulfur cubes use `Baby::None` for
/// their box while their renderer selects the small baby model and size, so
/// they keep their own transform.
fn builtin_age_scale(m: &Mob) -> f32 {
    if m.kind.always_baby
        && m.species() != Species::SulfurCube
        && matches!(
            super::species::def(m.species()).baby,
            super::species::Baby::None
        )
    {
        m.kind.baby_scale as f32
    } else {
        1.0
    }
}
/// `base_transform` from a pose of the entity's origin (`EntityRenderDispatcher.submit`
/// under a pose stack, as `SpawnerRenderer` draws the mob inside a spawner).
pub fn base_transform_at(m: &Mob, alpha: f32, origin: glam::Mat4) -> glam::Mat4 {
    let mut body = anim::body_rot(m, alpha);
    if shaking(m) {
        // LivingEntityRenderer.setupRotations: a rapid wobble.
        let ticks = (m.age as f32 + alpha).floor();
        body += (f64::from(ticks * 3.25).cos() * std::f64::consts::PI * 0.4) as f32;
    }
    // `state.hasPose(Pose.SLEEPING)`: a villager in its bed, or a player or
    // mannequin whose pose is sleeping, a bed under it or not.
    let asleep = if avatar(m) {
        m.extra.avatar_pose == crate::pose::Pose::Sleeping
    } else {
        m.species() == Species::Villager && super::villager::sleeping(m)
    };
    // With no bed orientation a sleeper lies the way its body faces, and
    // `submit` moves it toward no pillow.
    let sleep = asleep.then(|| super::villager::sleep_pose(m).unwrap_or((body, [0.0, 0.0])));
    // `LivingEntityRenderer.submit` moves a sleeper toward the pillow before
    // it scales the model, so the bed offset is not scaled and the pose after
    // it is. Keep the two apart.
    let (sleep_offset, rotation) = match sleep {
        Some((angle, step)) => {
            // The eye height of the standing pose (LivingEntityRenderer
            // extracts `getEyeHeight(Pose.STANDING)` for a bed).
            let eye = if avatar(m) {
                // `getEyeHeight(Pose.STANDING)` on an avatar is the standing
                // box's eye height, `minecraft:scale` included.
                m.kind.eye_height as f32 * m.model_scale()
            } else {
                m.awake_dims().2 as f32
            };
            let head = eye - 0.1;
            (
                glam::Mat4::from_translation(glam::Vec3::new(
                    -step[0] * head,
                    0.0,
                    -step[1] * head,
                )),
                // setupRotations for Pose.SLEEPING: the death roll and
                // Riptide's spin come first, and neither lays the sleeper
                // down or turns it by its body yaw.
                if m.death_time > 0 || m.extra.auto_spin_attack {
                    glam::Mat4::IDENTITY
                } else {
                    glam::Mat4::from_rotation_y(angle.to_radians())
                        * glam::Mat4::from_rotation_z(90.0_f32.to_radians())
                        * glam::Mat4::from_rotation_y(270.0_f32.to_radians())
                },
            )
        }
        None => (
            glam::Mat4::IDENTITY,
            super::aquatic::rotations(m, alpha, body)
                .unwrap_or_else(|| glam::Mat4::from_rotation_y((180.0 - body).to_radians())),
        ),
    };
    // `LivingEntityRenderer.submit`: `poseStack.scale(state.scale, ...)` for
    // every living entity, after the sleeping offset and before
    // setupRotations, so a pose translation scales with the model but the bed
    // it lies in does not.
    let age_scale = builtin_age_scale(m);
    let mut base = origin
        * sleep_offset
        * glam::Mat4::from_scale(glam::Vec3::splat(m.model_scale() * age_scale))
        * pufferfish_bob(m, alpha)
        * rotation;
    if m.death_time > 0 && !super::creaking::tearing_down(m) {
        let f = ((m.death_time as f32 + alpha - 1.0) / 20.0 * 1.6)
            .sqrt()
            .min(1.0);
        base *= glam::Mat4::from_rotation_z(f * flip_degrees(m).to_radians());
    } else if m.extra.auto_spin_attack {
        // Riptide: lying along the look direction, spinning 75 degrees a tick.
        let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
        base *= glam::Mat4::from_rotation_x((-90.0 - pitch).to_radians())
            * glam::Mat4::from_rotation_y(((m.age as f32 + alpha) * -75.0).to_radians());
    } else if anim::upside_down(m) && m.pose() != mod_api::Pose::Sleeping {
        // `setupRotations`: translate `(boundingBoxHeight + 0.1F) / scale` (the stack is
        // already scaled and `height()` is scaled, so the world lift stays `height() + 0.1`),
        // then 180 around Z. Sleeping is checked first in vanilla, so sleepers never flip.
        let lift = (m.height() + 0.1) / (m.model_scale() * age_scale);
        base *= glam::Mat4::from_translation(glam::Vec3::new(0.0, lift, 0.0))
            * glam::Mat4::from_rotation_z(PI);
    }
    // IronGolemRenderer.setupRotations, after LivingEntityRenderer's: the body
    // tilts side to side while it walks.
    if m.species() == Species::IronGolem {
        let s = anim::state(m, alpha);
        if s.speed >= 0.01 {
            let wp = s.pos + 6.0;
            let triangle_wave = ((wp % 13.0 - 6.5).abs() - 3.25) / 3.25;
            base *= glam::Mat4::from_rotation_z((6.5 * triangle_wave).to_radians());
        }
    }
    // AvatarRenderer.setupRotations, after LivingEntityRenderer's.
    if m.extra.fall_flying {
        let ticks = m.extra.fall_fly_ticks as f32 + alpha;
        let scale = (ticks * ticks / 100.0).min(1.0);
        let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
        if !m.extra.auto_spin_attack {
            base *= glam::Mat4::from_rotation_x((scale * (-90.0 - pitch)).to_radians());
        }
        let yaw = m.previous_head_yaw + wrap(m.head_yaw - m.previous_head_yaw) * alpha;
        let (look_x, look_z) = (-(yaw.to_radians()).msin(), (yaw.to_radians()).mcos());
        let v = m.extra.previous_velocity.lerp(m.velocity, f64::from(alpha));
        let view_scale = (pitch.to_radians()).mcos();
        let (look_x, look_z) = (look_x * view_scale, look_z * view_scale);
        let view_length = f64::from(look_x * look_x + look_z * look_z);
        let speed = v.x * v.x + v.z * v.z;
        if speed > f64::from(1.0e-5f32) && view_length > f64::from(1.0e-5f32) {
            let dot =
                (v.x * f64::from(look_x) + v.z * f64::from(look_z)) / (speed * view_length).sqrt();
            let sign = (v.x * f64::from(look_z) - v.z * f64::from(look_x)).signum();
            base *= glam::Mat4::from_rotation_y(
                (sign * horizon_core::jmath::acos(dot.abs().min(1.0))) as f32,
            );
        }
    } else if m.species() == Species::Drowned {
        // DrownedRenderer.setupRotations: tip toward the look pitch about
        // the middle of the box while swimming.
        let amount = m.extra.swim.amount(alpha);
        if amount > 0.0 {
            let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
            let middle = glam::Vec3::new(0.0, m.height() / 2.0, 0.0);
            base *= glam::Mat4::from_translation(middle)
                * glam::Mat4::from_rotation_x((amount * (-10.0 - pitch)).to_radians())
                * glam::Mat4::from_translation(-middle);
        }
    } else if m.extra.swim.amount(alpha) > 0.0 {
        // AvatarRenderer.setupRotations: tip forward with the swim amount,
        // following the pitch in water, then lie along the swimming box.
        let amount = m.extra.swim.amount(alpha);
        let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
        let target = if m.extra.swim.in_water {
            -90.0 - pitch
        } else {
            -90.0
        };
        base *= glam::Mat4::from_rotation_x((amount * target).to_radians());
        if m.extra.swim.visually {
            base *= glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.0, 0.3));
        }
    }
    base *= species_rotations(m, alpha);
    base *= glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
    base *= species_scale(m, alpha);
    if let Some(root) = m.mod_pose.as_ref().and_then(|p| p.root) {
        base *= mod_root(root);
    }
    base * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0))
}
/// A mod's move, turn and scale of the whole model (`ModPose::root`), laid under the model after
/// its scale as PlayerAnimationLibrary's `LivingEntityRendererMixin.doBodyTransform` does: turned
/// and scaled about the middle of the body, 12 pixels (0.75 blocks of this flipped frame) above
/// the feet, then moved by the offset.
fn mod_root(r: [f32; 9]) -> glam::Mat4 {
    let middle = glam::Vec3::new(0.0, 0.75, 0.0);
    glam::Mat4::from_translation(glam::Vec3::new(r[0], r[1], r[2]) / 16.0 - middle)
        * glam::Mat4::from_quat(glam::Quat::from_euler(
            glam::EulerRot::ZYX,
            r[5],
            r[4],
            r[3],
        ))
        * glam::Mat4::from_scale(glam::Vec3::new(r[6], r[7], r[8]))
        * glam::Mat4::from_translation(middle)
}
/// `PufferfishRenderer.setupRotations`: `translate(0, cos(ageInTicks * 0.05) * 0.08, 0)`
/// before the usual rotations, so a pufferfish bobs up and down.
fn pufferfish_bob(m: &Mob, alpha: f32) -> glam::Mat4 {
    if m.species() != Species::Pufferfish {
        return glam::Mat4::IDENTITY;
    }
    glam::Mat4::from_translation(glam::Vec3::new(
        0.0,
        pufferfish_bob_y(m.age as f32 + alpha),
        0.0,
    ))
}
fn pufferfish_bob_y(age_in_ticks: f32) -> f32 {
    (age_in_ticks * 0.05).mcos() * 0.08
}
/// `LivingEntityRenderer.isShaking`: a fully frozen mob (the skeleton's own
/// `isShaking` is its stray conversion only), converting zombies, piglins
/// and hoglins, a zombie villager being cured and a cold strider.
fn shaking(m: &Mob) -> bool {
    if m.is_fully_frozen() && m.species() != Species::Skeleton {
        return true;
    }
    match m.species() {
        Species::Strider => super::strider::suffocating(m),
        Species::ZombieVillager => super::zombie_villager::is_converting(m),
        Species::Skeleton => m.extra.counter2 > 0,
        Species::Piglin | Species::PiglinBrute | Species::Hoglin => {
            !m.extra.flag2 && m.extra.counter2 > 0
        }
        _ => super::undead::shivering(m),
    }
}
fn flip_degrees(m: &Mob) -> f32 {
    match m.species() {
        Species::Spider | Species::CaveSpider | Species::Silverfish | Species::Endermite => 180.0,
        _ => 90.0,
    }
}
fn species_rotations(m: &Mob, alpha: f32) -> glam::Mat4 {
    match m.species() {
        Species::Cat => super::tame::cat_rotations(m, alpha),
        Species::Panda => super::panda::rotations(m, alpha),
        Species::Shulker => super::shulker::rotations(m),
        // FoxRenderer.setupRotations: the body follows a pounce's pitch.
        Species::Fox if super::fox::flag(m, super::fox::POUNCING | super::fox::FACEPLANTED) => {
            let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
            glam::Mat4::from_rotation_x((-pitch).to_radians())
        }
        // PhantomRenderer.setupRotations: the body follows its pitch.
        Species::Phantom => {
            let pitch = m.previous_head_pitch + (m.head_pitch - m.previous_head_pitch) * alpha;
            glam::Mat4::from_rotation_x(pitch.to_radians())
        }
        _ => glam::Mat4::IDENTITY,
    }
}
/// Creeper.getSwelling: the fuse's progress, past 1 in its last two ticks.
pub fn creeper_swelling(m: &Mob, alpha: f32) -> f32 {
    (m.previous_swell as f32 + alpha * (m.swell - m.previous_swell) as f32)
        / (m.max_swell - 2) as f32
}
/// LivingEntityRenderer.getOverlayCoords for the body: the hurt red, or a
/// swelling creeper's white flash. Layers take the red only (progress 0).
fn body_overlay(m: &Mob, alpha: f32) -> u32 {
    let white = if m.species() == Species::Creeper {
        crate::overlay::creeper_progress(creeper_swelling(m, alpha))
    } else {
        0.0
    };
    crate::overlay::living(white, red_overlay(m))
}
/// LivingEntityRenderState.hasRedOverlay: hurt or dying (not a creaking
/// tearing down).
pub fn red_overlay(m: &Mob) -> bool {
    m.hurt_time > 0 || (m.death_time > 0 && !super::creaking::tearing_down(m))
}
fn species_scale(m: &Mob, alpha: f32) -> glam::Mat4 {
    if avatar(m) {
        // AvatarRenderer.scale, shared by the inventory and world renderer.
        // The entity's own `scale` is `LivingEntityRenderer.submit`'s, applied
        // by `base_transform_at` before setupRotations.
        return glam::Mat4::from_scale(glam::Vec3::splat(0.9375));
    }
    match m.species() {
        Species::Wither => {
            glam::Mat4::from_scale(glam::Vec3::splat(super::wither::scale(m, alpha)))
        }
        Species::Creeper => {
            // CreeperRenderer.scale: swelling with a wobble.
            let g = creeper_swelling(m, alpha);
            let wobble = 1.0 + (g * 100.0).msin() * g * 0.01;
            let s = g.clamp(0.0, 1.0);
            let s4 = s * s * s * s;
            let xz = (1.0 + s4 * 0.4) * wobble;
            let y = (1.0 + s4 * 0.1) / wobble;
            glam::Mat4::from_scale(glam::Vec3::new(xz, y, xz))
        }
        Species::Slime | Species::MagmaCube => super::cube::scale(m, alpha),
        Species::SulfurCube => super::sulfur_cube::scale(m, alpha),
        Species::Phantom => {
            // PhantomRenderer.scale: 15% bigger per size, and the model moved
            // down to the box (it is modelled 1.3125 blocks above the feet).
            let s = 1.0 + 0.15 * m.extra.size as f32;
            glam::Mat4::from_scale(glam::Vec3::splat(s))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.3125, 0.1875))
        }
        _ => glam::Mat4::IDENTITY,
    }
}
/// Draw a part tree with a pose map, texture rect, colour and light.
pub fn draw(
    part: &Part,
    base: glam::Mat4,
    poses: &Poses,
    uv: [f32; 4],
    color: u32,
    light: u32,
    overlay: u32,
    out: &mut Vec<Vertex>,
) {
    draw_scrolled(part, base, poses, uv, 0.0, color, light, overlay, out);
}
/// `draw` for a texture that scrolls: the vertex's U is moved by the offset
/// and wraps inside the texture, as the texture matrix of
/// `RenderTypes.breezeWind` does.
pub fn draw_scrolled(
    part: &Part,
    base: glam::Mat4,
    poses: &Poses,
    uv: [f32; 4],
    scroll: f32,
    color: u32,
    light: u32,
    overlay: u32,
    out: &mut Vec<Vertex>,
) {
    draw_normals(
        part,
        base,
        ModelNormals::new(base),
        poses,
        uv,
        scroll,
        color,
        light,
        overlay,
        out,
    );
}
fn draw_normals(
    part: &Part,
    base: glam::Mat4,
    normals: ModelNormals,
    poses: &Poses,
    uv: [f32; 4],
    scroll: f32,
    color: u32,
    light: u32,
    overlay: u32,
    out: &mut Vec<Vertex>,
) {
    let p = poses.pose(part);
    let m = posed(base, p);
    if poses.is_hidden(part) || p[6] == 0.0 && p[7] == 0.0 && p[8] == 0.0 {
        return;
    }
    let normals = normals.part(p);
    // `skips` is a name lookup: ask once per part, not once per polygon. A part
    // hidden this way still draws its children, so only the polygons are gated.
    let core =
        scroll == 0.0 && matches!(overlay, 0 | 1 | 5 | 16..=31) && uv[0] < uv[2] && uv[1] < uv[3];
    if !poses.skips(part) {
        for poly in &part.polygons {
            let normal = poly.vertex_normal(normals);
            for v in poly.vertices {
                let pos = m.transform_point3(glam::Vec3::new(v[0], v[1], v[2]) / 16.0);
                // The armour glint scrolls the layer's model UV in the shader;
                // the item path already passed its transformed UV.
                let glint_uv = if matches!(overlay, ARMOR_GLINT | ARMOR_GLINT_ONLY) {
                    [v[3], v[4]]
                } else if core {
                    // Its signed V tags the source rect for the resource-pack model
                    // pass. Native rendering ignores glint_uv on these materials.
                    [uv[0], -uv[1]]
                } else {
                    [0.0, 0.0]
                };
                out.push(Vertex {
                    normal,
                    pos: pos.to_array(),
                    uv: [
                        uv[0] + (uv[2] - uv[0]) * scroll_u(v[3], scroll),
                        uv[1] + (uv[3] - uv[1]) * v[4],
                    ],
                    layer: overlay,
                    color,
                    light,
                    glint_uv,
                });
            }
        }
    }
    for c in &part.children {
        draw_normals(c, m, normals, poses, uv, scroll, color, light, overlay, out);
    }
}
/// A part's matrix under `base` for its pose (`ModelPart.translateAndRotate`
/// and its scale), as `draw` and the GPU path (`super::skin`) both use it.
pub(super) fn posed(base: glam::Mat4, p: [f32; 9]) -> glam::Mat4 {
    base * glam::Mat4::from_translation(glam::Vec3::new(p[0], p[1], p[2]) / 16.0)
        * glam::Mat4::from_quat(glam::Quat::from_euler(
            glam::EulerRot::ZYX,
            p[5],
            p[4],
            p[3],
        ))
        * glam::Mat4::from_scale(glam::Vec3::new(p[6], p[7], p[8]))
}

/// Keeps the original multiplication order when the local rotation was reused.
#[inline]
pub(super) fn posed_rotated(
    base: glam::Mat4,
    p: [f32; 9],
    rotation: glam::Mat4,
    identity_rot: bool,
) -> glam::Mat4 {
    let mut m = base;
    if p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0 {
        let tx = p[0] / 16.0;
        let ty = p[1] / 16.0;
        let tz = p[2] / 16.0;
        m.w_axis = (((base.x_axis * tx) + (base.y_axis * ty)) + (base.z_axis * tz)) + base.w_axis;
    }
    if !identity_rot {
        m *= rotation;
    }
    if p[6] != 1.0 || p[7] != 1.0 || p[8] != 1.0 {
        m.x_axis *= p[6];
        m.y_axis *= p[7];
        m.z_axis *= p[8];
    }
    m
}
/// `draw_scrolled` through the GPU path when the mob takes it (`skin`), on
/// the CPU otherwise.
pub fn put(
    skin: &mut Option<&mut super::skin::Skin>,
    part: &std::sync::Arc<Part>,
    base: glam::Mat4,
    poses: &Poses,
    uv: [f32; 4],
    scroll: f32,
    color: u32,
    light: u32,
    overlay: u32,
    out: &mut Vec<Vertex>,
) {
    let paint = super::skin::Paint {
        uv,
        scroll,
        color,
        light,
        overlay,
    };
    if let Some(skin) = skin
        && skin.draw(part, base, poses, paint)
    {
        return;
    }
    draw_scrolled(part, base, poses, uv, scroll, color, light, overlay, out);
}
/// Render a mob with its variant model, texture and layers.
pub fn render(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    out: &mut Vec<Vertex>,
) {
    render_with(
        m,
        alpha,
        camera,
        atlas,
        light,
        data,
        &Default::default(),
        &[],
        out,
    );
}
/// `render` plus extra layers posed like the body (`HumanoidArmorLayer`:
/// the armour model's parts copy the body's): (model, texture rect, colour,
/// overlay: 0 or `ARMOR_GLINT`, as `EquipmentLayerRenderer` never tints them).
/// `worn` is the mob's [`WornArmor`].
pub fn render_with(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    out: &mut Vec<Vertex>,
) {
    render_with_hidden(
        m,
        alpha,
        camera,
        atlas,
        light,
        data,
        worn,
        extra,
        Default::default(),
        None,
        out,
    );
}
/// [`render_with`], with the parts a mod's `render_player_pre` hid left out of the body (after Skin
/// Customization) and the layers on its own model; the armour in `extra` and the other layers keep
/// every part. `parts`, given while the mods' post hooks want them, gets the humanoid parts as the
/// body was drawn ([`PosedParts`](mod_api::PosedParts)); it stays None for a mob that isn't a
/// humanoid or isn't drawn.
pub fn render_with_hidden(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    hidden: mod_api::HiddenParts,
    mut parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
) {
    let paint = Some(body_color(m, alpha));
    // The invisibility effect hides the model (a drinking wandering trader);
    // an illusioner shows its four mirror images instead.
    if m.is_invisible() {
        if m.species() == Species::Illusioner {
            let age = m.age as f32 + alpha;
            for (i, off) in super::illusioner::offsets(m, alpha).iter().enumerate() {
                let w = super::illusioner::wobble(i, age);
                let shifted =
                    camera - glam::DVec3::new(off[0] + w[0], off[1] + w[1], off[2] + w[2]);
                let base = base_transform(m, alpha, shifted);
                render_visible(
                    m,
                    alpha,
                    base,
                    atlas,
                    light,
                    data,
                    worn,
                    extra,
                    paint,
                    hidden,
                    parts.as_deref_mut(),
                    out,
                    None,
                );
            }
        }
        return;
    }
    render_visible(
        m,
        alpha,
        base_transform(m, alpha, camera),
        atlas,
        light,
        data,
        worn,
        extra,
        paint,
        hidden,
        parts,
        out,
        None,
    );
}
/// Read guards for the resource-pack tables checked per mob, hoisted once per
/// frame across the mob render loop to avoid repeated `RwLock::read` atomics.
pub struct RenderPacks<'a> {
    cem: std::sync::RwLockReadGuard<'a, std::sync::Arc<super::cem::CemModels>>,
    random: std::sync::RwLockReadGuard<'a, horizon_optifine::random_textures::RandomTextures>,
    blinks: std::sync::RwLockReadGuard<'a, horizon_optifine::blink::Blinks>,
    emissive: std::sync::RwLockReadGuard<'a, std::sync::Arc<horizon_optifine::emissive::Emissive>>,
}
impl RenderPacks<'_> {
    #[inline]
    pub fn has_cem(&self) -> bool {
        !self.cem.is_empty()
    }

    /// A retained atlas pose would keep the old UVs when a pack switches
    /// to a random variant or its blink frame between pose updates.
    pub fn has_sprite_variants(&self, texture: &str) -> bool {
        self.random.get(texture).is_some() || self.blinks.get(texture).is_some()
    }
}
/// Acquires [`RenderPacks`] once for a batch of mob renders.
pub fn packs(data: &MobData) -> RenderPacks<'_> {
    RenderPacks {
        cem: data
            .cem
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        random: data
            .random_textures
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        blinks: data
            .blinks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        emissive: data
            .emissive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

thread_local! {
    static LAYER_POOL: std::cell::RefCell<Vec<Vec<Layer>>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Standalone dynamic GPU texture handle for the player/mannequin body currently being
    /// rendered, set by [`with_dynamic_skin`].
    static DYNAMIC_SKIN: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with `handle` active as the standalone dynamic GPU texture for an avatar's skin.
pub fn with_dynamic_skin<R>(handle: Option<u32>, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<u32>);
    impl Drop for Reset {
        fn drop(&mut self) {
            DYNAMIC_SKIN.with(|cell| cell.set(self.0));
        }
    }
    let previous = DYNAMIC_SKIN.with(|cell| cell.replace(handle));
    let _guard = Reset(previous);
    f()
}
struct PooledLayers(Vec<Layer>);
impl PooledLayers {
    fn take() -> Self {
        Self(
            LAYER_POOL
                .try_with(|pool| pool.borrow_mut().pop())
                .ok()
                .flatten()
                .unwrap_or_default(),
        )
    }
}
impl std::ops::Deref for PooledLayers {
    type Target = Vec<Layer>;
    fn deref(&self) -> &Vec<Layer> {
        &self.0
    }
}
impl std::ops::DerefMut for PooledLayers {
    fn deref_mut(&mut self) -> &mut Vec<Layer> {
        &mut self.0
    }
}
impl Drop for PooledLayers {
    fn drop(&mut self) {
        let mut v = std::mem::take(&mut self.0);
        v.clear();
        let _ = LAYER_POOL.try_with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < 4 {
                pool.push(v);
            }
        });
    }
}

/// `render` with the model's ordinary draws posed on the GPU when the mob
/// allows it (`super::skin`): the same picture, no vertices on the CPU.
/// `hidden` and `parts` as for [`render_with_hidden`].
pub fn render_skinned(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: &mut super::skin::Skin,
) {
    let packs = packs(data);
    render_skinned_with_packs(
        m, alpha, camera, atlas, light, data, &packs, worn, hidden, parts, out, skin, None,
    );
}

/// Camera-relative item transforms for this mob's two physical hands. Fresh for each mob;
/// an absent transform asks the item layer to use the ordinary standalone path.
#[derive(Default)]
pub struct HeldTransforms(pub(super) [Option<glam::Mat4>; 2]);

impl HeldTransforms {
    pub fn get(&self, left: bool) -> Option<glam::Mat4> {
        self.0[usize::from(left)]
    }
}

/// [`render_skinned`] reusing [`RenderPacks`] acquired once for the frame, and
/// optionally computing the held-item transforms from the already posed body for
/// the following item layer.
pub fn render_skinned_with_packs(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    packs: &RenderPacks<'_>,
    worn: &WornArmor,
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: &mut super::skin::Skin,
    mut hands: Option<&mut HeldTransforms>,
) {
    if let Some(dst) = hands.as_deref_mut() {
        *dst = HeldTransforms::default();
    }
    if m.is_invisible() {
        render_with_hidden(
            m,
            alpha,
            camera,
            atlas,
            light,
            data,
            worn,
            &[],
            hidden,
            parts,
            out,
        );
        return;
    }
    render_visible_with_packs(
        m,
        alpha,
        base_transform(m, alpha, camera),
        atlas,
        light,
        data,
        packs,
        worn,
        &[],
        Some(body_color(m, alpha)),
        hidden,
        parts,
        out,
        Some(skin),
        false,
        hands,
    );
}
/// `CapeLayer.submit` with `PlayerCapeModel`: the player model's body posed
/// as the player's, its cape turned by `ModelPart.rotateBy` with the cape's
/// flap and leans. `base` is the player's root transform (moved out over a
/// chestplate); `uv` the cape texture.
pub fn cape(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    uv: [f32; 4],
    light: u32,
    data: &MobData,
    uv_of: &dyn Fn(&str) -> Option<[f32; 4]>,
    out: &mut Vec<Vertex>,
) {
    // Read the upper-body bend before holding the CEM read guard (upper_body reads it too).
    let upper = upper_body(m, data);
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let custom = (!cem.is_empty())
        .then(|| cem.layer_of("player#cape", m))
        .flatten();
    let Some(model) = custom
        .map(|c| &c.model)
        .or_else(|| m.kind.layer("player#cape"))
    else {
        return;
    };
    let s = anim::state(m, alpha);
    let mut poses = Poses::pooled();
    poses.reset(model);
    anim::setup(m, &s, &mut poses, &data.animations);
    let at = m.presentation_pose().position(alpha).components();
    let body = anim::body_rot(m, alpha);
    // LivingEntityRenderState.fallFlyingScale.
    let ticks = m.extra.fall_fly_ticks as f32 + alpha;
    let gliding = (ticks * ticks / 100.0).clamp(0.0, 1.0);
    let [flap, lean, lean2] = m.extra.avatar.cape(alpha, at, body, gliding);
    let pose = poses.get("cape");
    let by = glam::Quat::from_rotation_y(-PI)
        * glam::Quat::from_rotation_x((6.0 + lean / 2.0 + flap).to_radians())
        * glam::Quat::from_rotation_z((lean2 / 2.0).to_radians())
        * glam::Quat::from_rotation_y((180.0 - lean2 / 2.0).to_radians());
    let now = glam::Quat::from_euler(glam::EulerRot::ZYX, pose[5], pose[4], pose[3]);
    let (z, y, x) = (now * by).to_euler(glam::EulerRot::ZYX);
    (pose[3], pose[4], pose[5]) = (x, y, z);
    // It hangs from the shoulders: a body a mod bent (`set_player_pose`) carries it on its chest.
    if let Some(upper) = upper {
        *pose = anim::carried(upper, *pose);
    }
    if let Some(animation) = custom.and_then(|c| c.animation.as_ref()) {
        animation.run(m, &s, &mut poses);
    }
    fire_living_model_posed(m, alpha, "player#cape", model, &mut poses);
    // A `.jem`'s bones with a texture of their own draw in it, as other CEM layers do.
    let textured = if custom.is_some_and(|c| !c.borrowed) {
        part_textures(custom, &|t| uv_of(t).map(|uv| (uv, None)))
    } else {
        Vec::new()
    };
    if textured.is_empty() {
        // RenderTypes.entitySolid with OverlayTexture.NO_OVERLAY.
        draw(model, base, &poses, uv, 0xFFFF_FFFF, light, 0, out);
        return;
    }
    let mut layer_painters = Vec::new();
    painters(model, &textured, &mut layer_painters);
    let mut main = Poses::pooled();
    only_painted_by(model, &layer_painters, None, &poses, &mut main);
    draw(model, base, &main, uv, 0xFFFF_FFFF, light, 0, out);
    let mut painted = Poses::pooled();
    for (j, bone) in textured.iter().enumerate() {
        let Some(bone_uv) = bone.uv else { continue };
        only_painted_by(model, &layer_painters, Some(j), &poses, &mut painted);
        draw(model, base, &painted, bone_uv, 0xFFFF_FFFF, light, 0, out);
    }
}
/// The matrix (in blocks) of the upper half of `m`'s body in the body's space when a mod bent it
/// at the waist (`set_player_pose`), for what hangs from the shoulders: the elytra's wings.
/// `None` when the body model drawn for `m` (a CEM custom model, a 3D skin layer, or its type's
/// own) has no split upper half for the bend to turn, as in [`anim::upper_body`]: a body that
/// cannot bend carries nothing.
pub fn upper_body(m: &Mob, data: &MobData) -> Option<glam::Mat4> {
    let (model_key, _) = body(m);
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !cem.is_empty()
        && let Some(custom) = cem.layer_of(cem_key(&model_key), m)
    {
        return anim::upper_body(m.mod_pose.as_deref(), &custom.model);
    }
    drop(cem);
    if let Some(skin_3d) = &m.skin_3d {
        return anim::upper_body(m.mod_pose.as_deref(), skin_3d);
    }
    let model = match m.kind.layer(&model_key) {
        Some(layer) => layer,
        None => &m.kind.model,
    };
    anim::upper_body(m.mod_pose.as_deref(), model)
}
/// `Deadmau5EarsLayer.submit` with `PlayerEarsModel`: the player model's
/// head carrying two 6x6x1 ears (the model's other cubes are cleared),
/// drawn with the player's skin as `RenderTypes.entitySolid`. The caller has
/// checked `showExtraEars`; an invisible avatar draws no ears.
pub fn ears(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    uv: [f32; 4],
    light: u32,
    data: &MobData,
    out: &mut Vec<Vertex>,
) {
    if m.is_invisible() {
        return;
    }
    let Some(model) = m.kind.layer("player#ears") else {
        return;
    };
    let s = anim::state(m, alpha);
    let mut poses = Poses::pooled();
    poses.reset(model);
    anim::setup(m, &s, &mut poses, &data.animations);
    // LivingEntityRenderer.getOverlayCoords(state, 0.0F).
    draw(
        model,
        base,
        &poses,
        uv,
        0xFFFF_FFFF,
        light,
        body_overlay(m, alpha),
        out,
    );
}
/// `PlayerModel.bodyParts`: what `getRandomBodyPart` picks from.
const BODY_PARTS: [&str; 6] = [
    "head",
    "body",
    "left_arm",
    "right_arm",
    "left_leg",
    "right_leg",
];

/// The cubes of a part as `ModelPart.cubes` has them: min and max corners in
/// model units. The part keeps six faces per cube, in cube order.
fn cube_bounds(part: &Part) -> Vec<[f32; 6]> {
    // A player limb or body split at the joint (`Part::split_limbs`) is still the one cube.
    if let Some(limb) = super::LIMBS.iter().find(|l| l.part == part.name)
        && let Some(half) = part.children.iter().find(|c| c.name == limb.half)
    {
        let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
        for v in part
            .polygons
            .iter()
            .chain(&half.polygons)
            .flat_map(|f| f.vertices)
        {
            for k in 0..3 {
                b[k] = b[k].min(v[k]);
                b[3 + k] = b[3 + k].max(v[k]);
            }
        }
        return vec![b];
    }
    let size = if part.polygons.len().is_multiple_of(6) {
        6
    } else {
        part.polygons.len().max(1)
    };
    part.polygons
        .chunks(size)
        .map(|faces| {
            let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
            for v in faces.iter().flat_map(|f| f.vertices) {
                for k in 0..3 {
                    b[k] = b[k].min(v[k]);
                    b[3 + k] = b[3 + k].max(v[k]);
                }
            }
            b
        })
        .collect()
}

/// `StuckInBodyLayer.snapToFace`.
fn snap_to_face(value: f32) -> f32 {
    if value > 0.5 { 1.0 } else { 0.5 }
}

/// The most arrows or stingers drawn stuck in one body. Vanilla draws the
/// whole count, which only grows by one per hit and drains over time, so a
/// player rarely carries more than a few dozen; past that more copies look
/// alike, while a count a server or mod sets (up to 2^31) would cost a frame
/// that many models.
pub const MAX_STUCK_DRAWN: i32 = 128;

/// One copy `StuckInBodyLayer.submit` places: an index into `BODY_PARTS`, a
/// cube of that part and the point in it (`snapToFace`d on the surface).
#[derive(Clone, Copy, Debug, PartialEq)]
struct StuckPlacement {
    part: usize,
    cube: usize,
    mid: [f32; 3],
}

/// `StuckInBodyLayer.submit`'s random draws for the first `count` copies
/// (at most `MAX_STUCK_DRAWN`), from a random seeded by the entity id `id`:
/// a body part, one of its `cubes(part)` cubes, a point in it. A part with no
/// cube ends the copies.
fn stuck_placements(
    id: i32,
    count: i32,
    on_surface: bool,
    cubes: impl Fn(usize) -> usize,
) -> impl Iterator<Item = StuckPlacement> {
    use horizon_core::random::{LegacyRandom, RandomSource};
    let mut random = LegacyRandom::new(i64::from(id));
    std::iter::from_fn(move || {
        let part = random.next_int_bound(BODY_PARTS.len() as i32).unwrap_or(0) as usize;
        let cube = random.next_int_bound(cubes(part) as i32).ok()? as usize;
        let mut mid = [
            random.next_float(),
            random.next_float(),
            random.next_float(),
        ];
        if on_surface {
            let plane = random.next_int_bound(3).unwrap_or(0) as usize;
            if plane < 3 {
                mid[plane] = snap_to_face(mid[plane]);
            }
        }
        Some(StuckPlacement { part, cube, mid })
    })
    .take(count.clamp(0, MAX_STUCK_DRAWN) as usize)
}

/// The part that carries what is stuck at height `y` of the cube `cube` (`cube_bounds`) of the
/// part `name`: the half that turns (`Limb::half`) of a limb or body split at the joint, half way
/// down, when `y` lies on that half's side (below the joint for a limb, above it for the body),
/// so it moves with a bent forearm, shin or chest; else `name` itself.
fn stuck_part(name: &str, cube: [f32; 6], y: f32) -> &str {
    let Some(limb) = super::LIMBS.iter().find(|l| l.part == name) else {
        return name;
    };
    let joint = (cube[1] + cube[4]) * 0.5;
    let turns = if limb.upper_turns {
        y < joint
    } else {
        y > joint
    };
    if turns { limb.half } else { name }
}

/// `StuckInBodyLayer.submit` (with `submitStuckItem`) for a player: `count`
/// copies of `item` (`ArrowLayer`'s arrow model, `BeeStingerLayer`'s stinger)
/// stuck in random cubes of the posed body, placed from a random source
/// seeded by the entity id `id`. `on_surface` is `PlacementStyle.ON_SURFACE`.
pub fn stuck_in_body(
    m: &Mob,
    id: i32,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    count: i32,
    on_surface: bool,
    item: &Part,
    uv: [f32; 4],
    light: u32,
    out: &mut Vec<Vertex>,
) {
    if count <= 0 {
        return;
    }
    let base = base_transform(m, alpha, camera);
    let s = anim::state(m, alpha);
    let (model_key, _) = body(m);
    let model = m
        .kind
        .layer(&model_key)
        .cloned()
        .unwrap_or_else(|| m.kind.model.clone());
    let mut poses = Poses::new(&model);
    anim::setup(m, &s, &mut poses, &data.animations);
    // A part the model lacks has no cubes, which ends the copies as before.
    let cubes = BODY_PARTS.map(|name| find_part(&model, name).map(cube_bounds).unwrap_or_default());
    for stuck in stuck_placements(id, count, on_surface, |part| cubes[part].len()) {
        let name = BODY_PARTS[stuck.part];
        let cube = cubes[stuck.part][stuck.cube];
        let mid = stuck.mid;
        let lerp = |k: usize| cube[k] + mid[k] * (cube[3 + k] - cube[k]);
        let Some(mut t) = part_matrix(&model, base, &poses, stuck_part(name, cube, lerp(1)), 0.0)
            .or_else(|| part_matrix(&model, base, &poses, name, 0.0))
        else {
            return;
        };
        t *= glam::Mat4::from_translation(glam::Vec3::new(lerp(0), lerp(1), lerp(2)) / 16.0);
        let (dx, dy, dz) = (
            -(mid[0] * 2.0 - 1.0),
            -(mid[1] * 2.0 - 1.0),
            -(mid[2] * 2.0 - 1.0),
        );
        let dxz = f64::from(dx * dx + dz * dz).sqrt() as f32;
        let degrees = |y: f32, x: f32| {
            (horizon_core::jmath::atan2(f64::from(y), f64::from(x))
                * f64::from(horizon_core::geometry::trig::RAD_TO_DEG)) as f32
        };
        let y_rot = degrees(dx, dz);
        let x_rot = degrees(dy, dxz);
        t *= glam::Mat4::from_rotation_y((y_rot - 90.0).to_radians())
            * glam::Mat4::from_rotation_z(x_rot.to_radians());
        super::render_model(item, t, &|p| p.pose, uv, light, 0, out);
    }
}
/// `ParrotOnShoulderLayer.submitOnShoulder`: a parrot of `variant` on the
/// avatar's left or right shoulder, in `ParrotModel.Pose.ON_SHOULDER` with
/// the avatar's walk animation, age and head turn. `base` is the avatar's
/// root transform; `parrot` the parrot's entity type (its model).
pub fn shoulder_parrot(
    avatar: &Mob,
    parrot: &super::MobType,
    variant: i32,
    left: bool,
    alpha: f32,
    base: glam::Mat4,
    atlas: Atlas,
    light: u32,
    out: &mut Vec<Vertex>,
) {
    let Some(uv) = atlas(&shoulder_parrot_texture(variant)) else {
        return;
    };
    let model = parrot.layer(&parrot.model_key()).unwrap_or(&parrot.model);
    let s = anim::State {
        baby: false,
        ..anim::state(avatar, alpha)
    };
    let mut poses = Poses::new(model);
    // ParrotRenderState.flapAngle stays 0.
    super::body_anim::parrot(
        &mut poses,
        &s,
        super::body_anim::ParrotPose::OnShoulder,
        0.0,
    );
    let y = shoulder_parrot_y(avatar.extra.crouching, anim::legacy_crouch_attachment_y());
    let x = if left { 0.4 } else { -0.4 };
    let base = base * glam::Mat4::from_translation(glam::Vec3::new(x, y, 0.0));
    // ParrotModel's cutout render type with OverlayTexture.NO_OVERLAY.
    draw(model, base, &poses, uv, 0xFFFF_FFFF, light, 0, out);
}
/// `ParrotOnShoulderLayer.submitOnShoulder`'s shoulder height. 1.8.9's crouch
/// pose leaves the body where it stands, so the parrot follows the body down
/// 3.2 model pixels (0.2 blocks) from vanilla's -1.3 to -1.5. `attachment_y`
/// is in model pixels; the translation is in blocks.
fn shoulder_parrot_y(crouching: bool, attachment_y: f32) -> f32 {
    if crouching {
        -1.3 + attachment_y / 16.0
    } else {
        -1.5
    }
}
/// `ParrotRenderer.getVariantTexture` for `Parrot.Variant.byId` (an id out
/// of range is clamped).
fn shoulder_parrot_texture(variant: i32) -> String {
    const NAMES: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "grey"];
    let name = usize::try_from(variant)
        .ok()
        .and_then(|i| NAMES.get(i))
        .unwrap_or(if variant < 0 { &NAMES[0] } else { &NAMES[4] });
    format!("entity/parrot/parrot_{name}")
}
/// `render_with` without the body, for a mob the viewer can't see:
/// `LivingEntityRenderer.submit` gets no render type for an invisible body
/// (`isBodyVisible`, `isInvisibleTo`), but its layers still draw
/// (`HumanoidArmorLayer`: the armour in `extra` and `worn`; the eyes, saddles and the others
/// [`layers`] keeps on an invisible body). `parts` as for [`render_with_hidden`], posed as the
/// layers draw over the unseen body.
pub fn render_layers(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
) {
    render_layers_with_hidden(
        m,
        alpha,
        camera,
        atlas,
        light,
        data,
        worn,
        extra,
        Default::default(),
        parts,
        out,
    );
}
/// [`render_layers`] with the parts a mod's render hook hid (`mod_render_pre`) left out.
pub fn render_layers_with_hidden(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
) {
    let base = base_transform(m, alpha, camera);
    render_visible(
        m, alpha, base, atlas, light, data, worn, extra, None, hidden, parts, out, None,
    );
}
/// Draws only the worn armour layers of `m` (`extra` for players, `worn` for humanoid mobs),
/// respecting the active `EquipmentScope` and `StockLayerScope`. Used by
/// `StockLayerDraw::draw_stock_layer` to redraw a hidden armour pass without redrawing the body
/// or other stock layers.
pub fn render_armor_only(
    m: &Mob,
    (alpha, camera, light): (f32, glam::DVec3, u32),
    atlas: Atlas,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    out: &mut Vec<Vertex>,
) {
    let base = base_transform(m, alpha, camera);
    render_visible_with_packs(
        m,
        alpha,
        base,
        atlas,
        light,
        data,
        &packs(data),
        worn,
        extra,
        None,
        Default::default(),
        None,
        out,
        None,
        true,
        None,
    );
}
/// `LivingEntityRenderer.getRenderType` for a body no one sees (`isBodyVisible` false, invisible
/// to the viewer) that appears glowing: `RenderTypes.outline(texture)`, the body drawn into the
/// outline only. The caller hands `out` to the outline pass, not to the frame.
pub fn render_outline_body(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    hidden: mod_api::HiddenParts,
    out: &mut Vec<Vertex>,
) {
    render_visible(
        m,
        alpha,
        base_transform(m, alpha, camera),
        atlas,
        light,
        data,
        worn,
        &[],
        Some(body_color(m, alpha)),
        hidden,
        None,
        out,
        None,
    );
}
/// A mob drawn under `origin` instead of at its position (the spinning mob
/// of `SpawnerRenderer.submitEntityInSpawner`).
pub fn render_posed(
    m: &Mob,
    alpha: f32,
    origin: glam::Mat4,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    out: &mut Vec<Vertex>,
) {
    let base = base_transform_at(m, alpha, origin);
    render_visible(
        m,
        alpha,
        base,
        atlas,
        light,
        data,
        worn,
        &[],
        Some(body_color(m, alpha)),
        Default::default(),
        None,
        out,
        None,
    );
}
/// The custom model's key of a body model: `main` is the wide player model, `kind.model`.
fn cem_key(model_key: &str) -> &str {
    if model_key == "main" {
        "player#main"
    } else {
        model_key
    }
}
/// Every texture [`render_visible`] may look up for `m` now (keep the two in step: a texture
/// drawn but not listed here never gets a random pick): the body's and each layer's, a
/// custom model's own texture beside them (`cem_texture` falls back to the vanilla one when
/// the atlas lacks it, and only the layer a `.jem` was made for takes it, `paints_with_jem`),
/// and the warden's glowing layers (whether they glow this frame or not). Random textures
/// choose a variant for each.
pub fn drawn_textures(m: &Mob, data: &MobData, worn: &WornArmor) -> Vec<String> {
    drawn_textures_picking(m, data, worn, &|key| m.random_textures.model(key))
}

/// [`drawn_textures`] with the custom models' random variants `pick` gives by layer key.
pub fn drawn_textures_picking(
    m: &Mob,
    data: &MobData,
    worn: &WornArmor,
    pick: &dyn Fn(&str) -> u32,
) -> Vec<String> {
    fn push(names: &mut Vec<String>, custom: Option<&super::cem::CemLayer>, vanilla: String) {
        if let Some(texture) = custom.and_then(|c| c.texture_for(&vanilla)) {
            names.push(texture.to_owned());
        }
        names.push(vanilla);
        // A bone's own texture picks its variant too (ETF's texture overrides: FA Details'
        // dyed wool).
        if let Some(custom) = custom {
            names.extend(custom.part_textures.iter().map(|(_, t)| t.clone()));
        }
    }
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (model_key, texture) = body(m);
    let cem_key = cem_key(&model_key);
    let mut names = Vec::new();
    let custom_body = (!cem.is_empty())
        .then(|| {
            let key = cem.climate_key(cem_key, m);
            cem.layer_picked(key, pick(key))
        })
        .flatten();
    push(&mut names, custom_body, texture.into_owned());
    let mut all_layers = layers(m, m.age as f32, worn);
    if m.species() == Species::Warden {
        for (model, texture, _) in super::warden::emissive_layers(m, 0.0) {
            all_layers.push(Layer {
                model: model.into(),
                texture: texture.into(),
                color: 0,
                full_bright: true,
                scroll: 0.0,
                worn: None,
            });
        }
    }
    let body_keys = [&*model_key, cem_key];
    for (i, layer) in all_layers.iter().enumerate() {
        let custom = (!cem.is_empty())
            .then(|| cem.layer_picked(&layer.model, pick(&layer.model)))
            .flatten()
            .filter(|_| paints_with_jem(&all_layers, i, body_keys));
        push(&mut names, custom, layer.texture.to_string());
    }
    if let Some((model, texture, _)) = energy_swirl(m, 0.0) {
        let custom = (!cem.is_empty())
            .then(|| cem.layer_picked(model, pick(model)))
            .flatten();
        push(&mut names, custom, texture.to_owned());
    }
    names
}
/// The texture a model drawn as `custom` takes: the `.jem`'s when the atlas has it, else
/// `vanilla` (a texture the atlas lacks would hide the model).
fn cem_texture<'a>(
    custom: Option<&'a super::cem::CemLayer>,
    vanilla: &'a str,
    atlas: Atlas<'_>,
) -> &'a str {
    custom
        .and_then(|c| c.texture_for(vanilla))
        .filter(|t| atlas(t).is_some())
        .unwrap_or(vanilla)
}
/// Custom entity model layer `key` as `m` draws it, falling back to `m`'s vanilla layer.
fn resolve_layer<'a>(
    cem: &'a super::cem::CemModels,
    m: &'a Mob,
    key: &str,
) -> Option<(Option<&'a super::cem::CemLayer>, &'a std::sync::Arc<Part>)> {
    let custom = (!cem.is_empty()).then(|| cem.layer_of(key, m)).flatten();
    let part = match custom {
        Some(custom) => &custom.model,
        None => m.kind.layer(key)?,
    };
    Some((custom, part))
}
/// EMF's biped pose transfer keeps each armour mesh's own pivots. Only named
/// humanoid transforms cross layers, never visibility or pack-local bones.
fn pose_armor(body: &Part, poses: &Poses, armor: &Part, out: &mut Poses) {
    *out.get(&armor.name) = poses.pose(body);
    for target in &armor.children {
        let name = target.name.as_str();
        if !matches!(
            name,
            "head" | "body" | "left_arm" | "right_arm" | "left_leg" | "right_leg"
        ) {
            continue;
        }
        let Some(source) = body.children.iter().find(|p| p.name == name) else {
            continue;
        };
        let mut pose = poses.pose(source);
        for (i, value) in pose[..3].iter_mut().enumerate() {
            *value += target.pose[i] - source.pose[i];
        }
        *out.get(name) = pose;
    }
    // Baby leggings have a separate waist beside the empty torso. Move it
    // around the torso pivot as if it were a child, in model pixels.
    if let Some(waist) = armor.children.iter().find(|p| p.name == "waist")
        && let Some(torso) = armor.children.iter().find(|p| p.name == "body")
    {
        let mut pose = out.pose(torso);
        let offset = glam::Vec3::from_slice(&waist.pose) - glam::Vec3::from_slice(&torso.pose);
        let position = posed(glam::Mat4::IDENTITY, pose).transform_point3(offset / 16.0) * 16.0;
        pose[..3].copy_from_slice(&position.to_array());
        *out.get("waist") = pose;
    }
}

/// Resets `poses` onto `part`, applies vanilla animations, any custom CEM animation, and finally
/// `living_model_posed` listeners when any mod subscribes.
fn pose_layer(
    animated_body: Option<(&Part, &Poses)>,
    model_key: &str,
    part: &std::sync::Arc<Part>,
    custom: Option<&super::cem::CemLayer>,
    m: &Mob,
    alpha: f32,
    s: &anim::State,
    data: &MobData,
    skin: Option<&super::skin::Skin>,
    poses: &mut Poses,
) {
    if let Some(skin_ref) = skin
        && let Some((table_id, keys, vals)) = skin_ref.models().cached_default_poses(part)
    {
        poses.reset_from_table(table_id, keys, vals);
    } else {
        poses.reset(part);
    }
    anim::setup(m, s, poses, &data.animations);
    if let Some(animation) = custom.and_then(|c| c.animation.as_ref()) {
        animation.run(m, s, poses);
    } else if let Some((body, body_poses)) = animated_body
        && armor_slot(model_key).is_some()
    {
        pose_armor(body, body_poses, part, poses);
    }
    fire_living_model_posed(m, alpha, model_key, part, poses);
}
/// A bone of a `.jem` that names a texture of its own: the sprite it draws with (the variant
/// the mob wears) and that sprite's emissive overlay. `uv` is `None` when the atlas lacks the
/// texture: the bone and the bones below it then draw with the layer's texture, as EMF draws
/// them with its missing texture rather than the parent's.
struct BoneTexture<'a> {
    bone: &'a str,
    uv: Option<[f32; 4]>,
    glow: Option<[f32; 4]>,
}
/// The bones of `custom` that name a texture of their own, with `uv`'s sprite and emissive
/// overlay for it.
fn part_textures<'a>(
    custom: Option<&'a super::cem::CemLayer>,
    uv: &dyn Fn(&str) -> Option<([f32; 4], Option<[f32; 4]>)>,
) -> Vec<BoneTexture<'a>> {
    custom.map_or(Vec::new(), |c| {
        c.part_textures
            .iter()
            .map(|(bone, texture)| {
                let found = uv(texture);
                BoneTexture {
                    bone: bone.as_str(),
                    uv: found.map(|(uv, _)| uv),
                    glow: found.and_then(|(_, glow)| glow),
                }
            })
            .collect()
    })
}
/// The painter of each bone of `model`, in pre-order: the index in `textured` of the nearest
/// bone at or above it that names a texture the atlas has, or `None` for the layer's own
/// texture (no such bone, or the nearest names one the atlas lacks).
fn painters(model: &Part, textured: &[BoneTexture], out: &mut Vec<Option<usize>>) {
    fn walk(
        part: &Part,
        painter: Option<usize>,
        textured: &[BoneTexture],
        out: &mut Vec<Option<usize>>,
    ) {
        let painter = match textured.iter().position(|t| t.bone == part.name) {
            Some(i) => textured[i].uv.map(|_| i),
            None => painter,
        };
        out.push(painter);
        for child in &part.children {
            walk(child, painter, textured, out);
        }
    }
    out.clear();
    walk(model, None, textured, out);
}
/// `from`, with the boxes skipped of every bone of `model` whose painter ([`painters`]) isn't
/// `only`.
fn only_painted_by(
    model: &Part,
    painters: &[Option<usize>],
    only: Option<usize>,
    from: &Poses,
    out: &mut Poses,
) {
    fn walk(
        part: &Part,
        painters: &[Option<usize>],
        next: &mut usize,
        only: Option<usize>,
        out: &mut Poses,
    ) {
        let painter = painters.get(*next).copied().flatten();
        *next += 1;
        if painter != only && !part.polygons.is_empty() {
            out.skip_draw(&part.name);
        }
        for child in &part.children {
            walk(child, painters, next, only, out);
        }
    }
    out.copy_from(from);
    walk(model, painters, &mut 0, only, out);
}
/// Whether `layers[i]` is the layer its model's `.jem` was made for, so the `.jem`'s texture
/// paints it: the first drawn with that model (`sheep#wool`, a wolf's armour). Later layers
/// on the same model are overlays (the armour's cracks), like those on the body's model
/// (`body`: eyes, collars, a villager's type and profession), and keep their own textures
/// over the new geometry.
fn paints_with_jem(layers: &[Layer], i: usize, body: [&str; 2]) -> bool {
    let key = &*layers[i].model;
    !body.contains(&key) && layers[..i].iter().all(|l| l.model != key)
}
/// The model a mob's body draws with — the packs' custom one when it has one — posed the way
/// the body draws it (the vanilla animation, then the pack's own), with the `attachments`
/// anchors its bones declare. Everything that anchors to a mob — an item in its hand, a
/// block on its head — walks the same tree the player saw.
fn posed_body(
    m: &Mob,
    alpha: f32,
    data: &MobData,
) -> (
    std::sync::Arc<Part>,
    anim::PooledPoses,
    Vec<(String, String, [f32; 3])>,
) {
    let s = anim::state(m, alpha);
    let (model_key, _) = body(m);
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let custom = (!cem.is_empty())
        .then(|| cem.layer_of(cem_key(&model_key), m))
        .flatten();
    let model = custom
        .map(|c| &c.model)
        .or(m.skin_3d.as_ref())
        .or_else(|| m.kind.layer(&model_key))
        .unwrap_or(&m.kind.model)
        .clone();
    let mut poses = Poses::pooled();
    let reused = MODEL_POSED_SCOPE.with_borrow(|scope| {
        let Some(body) = scope.as_ref().and_then(|scope| scope.body.as_ref()) else {
            return false;
        };
        if body.id != m.id || body.alpha != alpha || !std::sync::Arc::ptr_eq(&body.model, &model) {
            return false;
        }
        poses.copy_from(&body.poses);
        true
    });
    if !reused {
        pose_layer(
            None, &model_key, &model, custom, m, alpha, &s, data, None, &mut poses,
        );
    }
    let anchors = custom.map_or(Vec::new(), |c| c.anchors.clone());
    (model, poses, anchors)
}
/// The humanoid parts of a body drawn with `poses`, for the mods' post hooks and layers: read from the poses the
/// draw already made, so nothing is posed twice; fixed-size, nothing allocated.
pub fn posed_parts(poses: &Poses) -> Option<mod_api::PosedParts> {
    mod_api::PosedParts::new(|part| {
        let name = part.model_name();
        Some((poses.pose_of(name)?, !poses.is_hidden_named(name)))
    })
}
/// The part of a player's cape layer (`PlayerCapeModel`'s `cape`): hidden by a mod's
/// `render_player_pre`, the player draws no cape this frame (`AvatarRenderState.showCape`).
pub const CAPE_PART: &str = "cape";
/// Whether `hidden` leaves out `m`'s cape: [`CAPE_PART`], on a model that has a cape layer.
pub fn hides_cape(m: &Mob, hidden: &mod_api::HiddenParts) -> bool {
    m.kind.layer("player#cape").is_some() && hidden.contains_named(CAPE_PART)
}
// Validate names against this frame's model before mutating its body poses; the cape is a
// part of the cape layer's model (`hides_cape`), which the body's poses don't hold.
// Return the borrowed name so a repeated refusal never allocates an error string.
pub fn hide_parts<'a>(
    poses: &mut Poses,
    hidden: &'a mod_api::HiddenParts,
    has_cape: bool,
) -> Result<(), &'a str> {
    for name in hidden.names() {
        if poses.pose_of(name).is_none() && !(has_cape && name == CAPE_PART) {
            return Err(name);
        }
    }
    for name in hidden.names() {
        poses.visible(name, false);
    }
    Ok(())
}

#[derive(Default)]
struct HiddenPartReports {
    names: std::collections::HashMap<String, std::collections::HashSet<String>>,
    count: usize,
}

impl HiddenPartReports {
    // Mods can change their eight hidden names between frames. Never evict an entry (which
    // would report it again); after this process-wide budget, suppress new diagnostics too.
    const LIMIT: usize = 4096;

    fn first(&mut self, kind: &str, name: &str) -> bool {
        if self.count >= Self::LIMIT
            || self
                .names
                .get(kind)
                .is_some_and(|names| names.contains(name))
        {
            return false;
        }
        self.names
            .entry(kind.to_owned())
            .or_default()
            .insert(name.to_owned());
        self.count += 1;
        true
    }
}

pub fn report_unknown_hidden_part(kind: &str, name: &str) {
    // Shared by every renderer, including mirror views and different render threads.
    static REPORTS: std::sync::Mutex<Option<HiddenPartReports>> = std::sync::Mutex::new(None);
    let mut reports = REPORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if reports.get_or_insert_default().first(kind, name) {
        eprintln!("mob {kind}: unknown hidden part {name}");
    }
}

fn render_visible(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    // `submit`'s `tintedColor` to draw the body in, or `None` for its layers only.
    paint: Option<u32>,
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: Option<&mut super::skin::Skin>,
) {
    let packs = packs(data);
    render_visible_with_packs(
        m, alpha, base, atlas, light, data, &packs, worn, extra, paint, hidden, parts, out, skin,
        false, None,
    );
}

/// `from` refilled for the flat armour fallback draw of `model` (the model
/// the 3D skin layers' extrusion was built from): every part is skipped —
/// its own cubes are not drawn, its children still are — except the covered
/// outer parts in `covered`, which draw normally with everything under
/// them (a split outer part's turning half and bend band are its children).
/// A part under an outer part that is not covered — the half and band of an
/// extruded sleeve or trouser leg that stays extruded — is skipped with it:
/// drawn flat here it would double the extruded draw of the same texels.
fn flat_fallback_poses(model: &Part, covered: &[&str], from: &Poses, out: &mut Poses) {
    fn walk(part: &Part, covered: &[&str], outer_covered: Option<bool>, out: &mut Poses) {
        let outer_covered = if super::skin_layers::OUTER_PARTS.contains(&part.name.as_str()) {
            Some(covered.contains(&part.name.as_str()))
        } else {
            outer_covered
        };
        if outer_covered != Some(true) {
            out.skip_draw(&part.name);
        }
        for child in &part.children {
            walk(child, covered, outer_covered, out);
        }
    }
    out.copy_from(from);
    walk(model, covered, None, out);
}

fn render_visible_with_packs(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    atlas: Atlas,
    light: u32,
    data: &MobData,
    packs: &RenderPacks<'_>,
    worn: &WornArmor,
    extra: &[(&Part, [f32; 4], u32, u32, bool)],
    // `submit`'s `tintedColor` to draw the body in, or `None` for its layers only.
    paint: Option<u32>,
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: Option<&mut super::skin::Skin>,
    armor_only: bool,
    hands: Option<&mut HeldTransforms>,
) {
    // The armour is a layer: none for a spectator.
    let extra = if layers_shown(m) { extra } else { &[] };
    let overlay = u32::from(red_overlay(m));
    let s = anim::state(m, alpha);
    let (model_key, texture) = body(m);
    let cem = &*packs.cem;
    let cem_key = cem_key(&model_key);
    let custom_body = (!cem.is_empty())
        .then(|| cem.layer_of(cem_key, m))
        .flatten();
    let (model, body_in_layers): (&std::sync::Arc<Part>, bool) = match custom_body {
        Some(custom) => (&custom.model, false),
        // 3D skin layers: the player's own outer layer, one slab per painted
        // texel (`mobs::skin_layers`), in place of the flat inflated box.
        None => match &m.skin_3d {
            Some(skin_3d) => (skin_3d, false),
            None => match m.kind.layer(&model_key) {
                Some(layer) => (layer, true),
                None => (&m.kind.model, false),
            },
        },
    };
    let texture = cem_texture(custom_body, &texture, atlas);
    // OptiFine random textures and ETF blinking: the sprite a texture draws with instead, when
    // the atlas has it: the variant the mob wears, then its blink frame while it blinks (or
    // sleeps). The texture keeps its name for everything else.
    let random = &*packs.random;
    let blinks = &*packs.blinks;
    let sprite = |texture: &str| {
        let variant = (!random.is_empty())
            .then(|| super::random_textures::texture(m, random, texture))
            .flatten()
            .filter(|v| atlas(v).is_some());
        let frame = (!blinks.is_empty())
            .then(|| blinks.get(variant.unwrap_or(texture)))
            .flatten()
            .and_then(|b| {
                if super::villager::sleeping(m) {
                    Some(b.shut.as_str())
                } else {
                    b.frame(s.age as u32, m.id.wrapping_mul(0x9E37_79B1))
                }
            })
            .filter(|f| atlas(f).is_some());
        let name = frame.or(variant)?;
        Some((name, atlas(name)?))
    };
    // OptiFine emissive overlays: the drawn sprite's `_e`, at full brightness with the model's
    // shading, as OptiFine draws them.
    let emissive = &*packs.emissive;
    let emissive_uv = |drawn: &str| {
        if emissive.is_empty() {
            return None;
        }
        atlas(emissive.overlay(drawn)?)
    };
    let mut poses = Poses::pooled();
    pose_layer(
        None,
        &model_key,
        model,
        custom_body,
        m,
        alpha,
        &s,
        data,
        skin.as_deref(),
        &mut poses,
    );
    // Attachment helpers run later in this draw, after other layers have been posed.
    // Preserve the accepted body, not the most recently posed layer.
    MODEL_POSED_SCOPE.with_borrow_mut(|scope| {
        if let Some(scope) = scope {
            let mut accepted = Poses::pooled();
            accepted.copy_from(&poses);
            scope.body = Some(AcceptedBody {
                id: m.id,
                alpha,
                model: model.clone(),
                poses: accepted,
            });
        }
    });
    let mut all_layers = PooledLayers::take();
    if armor_only {
        if layers_shown(m) {
            humanoid_armor(m, worn, &mut all_layers);
        }
    } else {
        layers_into(m, s.age, worn, &mut all_layers);
    }
    // WardenRenderer: the translucent emissive layers fade with the animations. They are
    // `LivingEntityEmissiveLayer`s that aren't `alwaysVisible`: none on an invisible body.
    if !armor_only && m.species() == Species::Warden && !m.is_invisible() {
        for (model, texture, a) in super::warden::emissive_layers(m, alpha) {
            if a > 0.0 {
                all_layers.push(Layer {
                    model: model.into(),
                    texture: texture.into(),
                    color: ((a.clamp(0.0, 1.0) * 255.0) as u32) << 24 | 0x00FF_FFFF,
                    full_bright: true,
                    scroll: 0.0,
                    worn: None,
                });
            }
        }
    }
    let dynamic_handle = DYNAMIC_SKIN
        .with(std::cell::Cell::get)
        .filter(|_| avatar(m));
    // The GPU path takes the whole mob or none of it, so its draws keep their
    // order: only plain draws of models it can pose (no custom models,
    // translucent body or energy swirl, which the CPU path changes after
    // drawing), and with improved transparency off the tagged layers too.
    let mut skin = skin;
    let posable = match skin.as_deref_mut() {
        Some(skin) => {
            (dynamic_handle.is_none() || skin.models().tagged)
                && custom_body.is_none()
                && extra.is_empty()
                && m.species() != Species::SulfurCube
                && (!translucent_body(m)
                    || (skin.models().tagged && paint.is_none_or(|t| t >> 24 == 0xFF)))
                && energy_swirl(m, s.age).is_none()
                && skin.supports(model)
                && all_layers.iter().all(|layer| {
                    // With improved transparency off, a translucent layer's tag
                    // is the only difference from a plain draw.
                    (skin.models().tagged && (eyes_layer(m, layer) || !layer.full_bright)
                        || !layer.full_bright && !translucent_layer(m, layer))
                        && (cem.is_empty() || cem.layer_of(&layer.model, m).is_none())
                        && ((body_in_layers && layer.model == model_key)
                            || m.kind
                                .layer(&layer.model)
                                .is_none_or(|part| skin.supports(part)))
                })
        }
        None => false,
    };
    if !posable {
        skin = None;
    }
    // The parts a mod's `render_player_pre` or `render_living_pre` hid this frame: the body and the
    // layers over its own model (`getParentModel`) draw without them, the armour and the other
    // layers below with every part.
    // The 3D skin layers' slabs reach past the armour that covers the flat outer layer in
    // vanilla, so on the extruded body a part an armour piece is drawn over is drawn flat
    // instead — from the model the extrusion was built from, under the armour, whose depth
    // and cutouts then decide whether it shows (`skin_layers::ARMOUR_FLAT_FALLBACK`,
    // #30811). A slot holds a piece only when the worn stack
    // has an armour layer for it (an elytra or a carved pumpkin has none and covers
    // nothing), and a slot whose base armour is not drawn — a mod hid it, through
    // `render_worn_equipment` or the stock layer mask, as the armour layers below check —
    // covers nothing either. A piece covers only when at least one of its base layers
    // survives the draw filtering in `humanoid_armor`: a base layer is drawn iff
    // `armor_tint` of its undyed colour on the worn stack is not 0, so a piece whose
    // layers are all dyeable with no fallback colour, worn undyed, draws nothing and
    // covers nothing, so its parts stay extruded. A spectator draws no layers at all
    // (`layers_shown`), armour included, so its worn pieces cover nothing either.
    // At most the six outer parts, listed once each: the legs and feet slots
    // name the same pants parts, so a part already listed is not listed again.
    let mut covered: [&str; 6] = [""; 6];
    let mut covered_len = 0;
    if custom_body.is_none() && m.skin_3d.is_some() && layers_shown(m) {
        let stock = super::stock_layer_mask::hidden_stock_layers();
        let shown = shown_equipment();
        let slots = [
            (
                mod_api::ArmorLayerSlot::Head,
                mod_api::EquipmentRenderSlot::Head,
            ),
            (
                mod_api::ArmorLayerSlot::Chest,
                mod_api::EquipmentRenderSlot::Chest,
            ),
            (
                mod_api::ArmorLayerSlot::Legs,
                mod_api::EquipmentRenderSlot::Legs,
            ),
            (
                mod_api::ArmorLayerSlot::Feet,
                mod_api::EquipmentRenderSlot::Feet,
            ),
        ];
        for (i, (slot, worn_slot)) in slots.into_iter().enumerate() {
            let stack = m.extra.slot_stack(horizon_items::equipment::ARMOR[i]);
            if worn.armor[i].as_ref().is_some_and(|piece| {
                piece
                    .layers
                    .iter()
                    .any(|(_, undyed)| armor_tint(*undyed, stack) != 0)
            }) && stock.armor_visibility(slot).0
                && !shown.hides(worn_slot, mod_api::EquipmentRenderPart::Base)
            {
                for part in super::skin_layers::ARMOUR_FLAT_FALLBACK[i] {
                    if !covered[..covered_len].contains(part) {
                        covered[covered_len] = part;
                        covered_len += 1;
                    }
                }
            }
        }
    }
    let covered = &covered[..covered_len];
    // The body's poses with only the mod-hidden parts left out: the flat
    // fallback below starts from these, and so does the post hooks'
    // snapshot, since a covered part is still drawn (flat).
    let mut hidden_poses = Option::<anim::PooledPoses>::None;
    let base_poses: &Poses = if hidden.is_empty() {
        &poses
    } else {
        let hp = hidden_poses.get_or_insert_with(Poses::pooled);
        hp.copy_from(&poses);
        let has_cape = m.kind.layer("player#cape").is_some();
        if let Err(name) = hide_parts(hp, &hidden, has_cape) {
            report_unknown_hidden_part(&m.kind.id, name);
            return;
        }
        &*hp
    };
    // The extruded body's poses: the covered parts are left out of it, to be
    // drawn flat from the flat model instead.
    let mut covered_poses = Option::<anim::PooledPoses>::None;
    let body_poses: &Poses = if covered.is_empty() {
        base_poses
    } else {
        let cp = covered_poses.get_or_insert_with(Poses::pooled);
        cp.copy_from(base_poses);
        for part in covered {
            cp.visible(part, false);
        }
        &*cp
    };
    // The flat model the extrusion was built from (`skin_3d_model`: the
    // body's own layer, else its model), and the poses that draw only its
    // covered outer parts from it. A dynamic-texture avatar's draw rewrites
    // its vertices after drawing, which this plain extra draw does not
    // follow, so its covered parts stay left out as before.
    let flat_model: Option<std::sync::Arc<Part>> = if covered.is_empty() || dynamic_handle.is_some()
    {
        None
    } else {
        Some(m.kind.layer(&model_key).unwrap_or(&m.kind.model).clone())
    };
    let mut flat_poses = Option::<anim::PooledPoses>::None;
    let flat_poses: Option<&Poses> = match &flat_model {
        Some(flat) => {
            let fp = flat_poses.get_or_insert_with(Poses::pooled);
            flat_fallback_poses(flat, covered, base_poses, fp);
            Some(&**fp)
        }
        None => None,
    };
    // The mods' post hooks' snapshot: the body's parts as drawn, for `HumanoidMobRenderer`'s families
    // (`anim::extracts_humanoid`) only.
    if let Some(parts) = parts
        && anim::extracts_humanoid(m)
    {
        *parts = posed_parts(base_poses);
    }
    // A `.jem`'s bones with a texture of their own (Fresh Animations Details' sheep wool) draw
    // in it, after the rest of the body in the body's.
    // The variant the mob wears for each (`sprite`), else the texture itself.
    // Its emissive overlay is the drawn sprite's, as the body's is.
    let part_uv = |t: &str| {
        let (drawn, uv) = sprite(t).or_else(|| Some((t, atlas(t)?)))?;
        Some((uv, emissive_uv(drawn)))
    };
    let body_textured = part_textures(custom_body, &part_uv);
    let mut body_painters = Vec::new();
    let mut body_split = Option::<anim::PooledPoses>::None;
    let body_main: &Poses = if body_textured.is_empty() {
        body_poses
    } else {
        painters(model, &body_textured, &mut body_painters);
        let split = body_split.get_or_insert_with(Poses::pooled);
        only_painted_by(model, &body_painters, None, body_poses, split);
        &*split
    };
    let draw_body = |out: &mut Vec<Vertex>, skin: &mut Option<&mut super::skin::Skin>| {
        // A player or mannequin whose skin has no atlas sprite (an evicted or
        // never stored download) draws with its default skin, not invisibly.
        let drawn = if dynamic_handle.is_some() {
            None
        } else {
            sprite(texture).or_else(|| Some((texture, atlas(texture)?)))
        };
        let uv = if dynamic_handle.is_some() {
            Some([0.0, 0.0, 1.0, 1.0])
        } else {
            drawn.map(|(_, uv)| uv).or_else(|| {
                if avatar(m) {
                    atlas(&m.kind.texture)
                } else {
                    None
                }
            })
        };
        if let (Some(tint), Some(uv)) = (paint, uv) {
            let start = out.len();
            let mark = skin.as_deref().map(|skin| skin.frame.mark());
            put(
                skin,
                model,
                base,
                body_main,
                uv,
                0.0,
                tint,
                light,
                body_overlay(m, alpha),
                out,
            );
            if let Some(handle) = dynamic_handle {
                if let (Some(s), Some(mark)) = (skin.as_deref_mut(), mark)
                    && !s.frame.cutout_since(mark.0, handle)
                {
                    s.frame.truncate(mark);
                    *skin = None;
                    draw_scrolled(
                        model,
                        base,
                        body_main,
                        uv,
                        0.0,
                        tint,
                        light,
                        body_overlay(m, alpha),
                        out,
                    );
                }
                let dynamic_layer = if translucent_body(m) || tint >> 24 != 0xFF {
                    crate::gfx::DYNAMIC_TRANSLUCENT_OVERLAY
                } else {
                    crate::gfx::DYNAMIC_OPAQUE_OVERLAY
                };
                let glint_uv = crate::gfx::encode_dynamic_texture_handle(handle);
                for v in &mut out[start..] {
                    v.layer = (v.layer & !0xffff) | dynamic_layer;
                    v.glint_uv = glint_uv;
                }
            }
            // The covered outer parts, flat, under the armour (above): one
            // plain draw of the flat model with only those parts not
            // skipped, at this draw's tint, light and UV. It goes through
            // the CPU path only: the GPU skin path is keyed to the extruded
            // model this draw poses, and a stored-model miss there would
            // mark the whole batched body missed. The emissive overlay
            // below stays the extruded body's, so a covered part gets no
            // glow draw of its own.
            if let (Some(flat), Some(flat_poses)) = (&flat_model, flat_poses) {
                let mut cpu: Option<&mut super::skin::Skin> = None;
                put(
                    &mut cpu,
                    flat,
                    base,
                    flat_poses,
                    uv,
                    0.0,
                    tint,
                    light,
                    body_overlay(m, alpha),
                    out,
                );
            }
            if let Some(glow) = drawn.and_then(|(name, _)| emissive_uv(name)) {
                put(
                    skin,
                    model,
                    base,
                    body_main,
                    glow,
                    0.0,
                    tint,
                    FULL_BRIGHT,
                    0,
                    out,
                );
            }
            if !body_textured.is_empty() {
                let mut painted = Poses::pooled();
                for (j, bone) in body_textured.iter().enumerate() {
                    let Some(uv) = bone.uv else { continue };
                    only_painted_by(model, &body_painters, Some(j), body_poses, &mut painted);
                    put(
                        skin,
                        model,
                        base,
                        &painted,
                        uv,
                        0.0,
                        tint,
                        light,
                        body_overlay(m, alpha),
                        out,
                    );
                    if let Some(glow) = bone.glow {
                        put(
                            skin,
                            model,
                            base,
                            &painted,
                            glow,
                            0.0,
                            tint,
                            FULL_BRIGHT,
                            0,
                            out,
                        );
                    }
                }
            }
            // A body below full alpha (`forceTransparent`'s 654311423) blends too, without its
            // back faces (`RenderTypes.entityTranslucentCull`): a camera inside such a body sees
            // nothing of it, and it hides nothing drawn after it.
            let see_through = tint >> 24 != 0xFF;
            if dynamic_handle.is_none() && (translucent_body(m) || see_through) {
                mark_oit(&mut out[start..]);
                if see_through {
                    for vertex in &mut out[start..] {
                        vertex.normal = crate::mesher::cull_back(vertex.normal);
                    }
                }
                if let (Some(skin), Some((first, ..))) = (skin.as_deref_mut(), mark) {
                    for job in &mut skin.frame.jobs[first..] {
                        job.overlay |= crate::gfx::OIT_ENTITY;
                        job.cull |= u32::from(see_through);
                    }
                    if see_through {
                        skin.forget_walk();
                    }
                }
            }
        }
    };
    // The translucent shell writes depth: draw the opaque core before it.
    let shell_last = m.species() == Species::SulfurCube;
    if !shell_last {
        draw_body(out, &mut skin);
    }
    // Reuse this body's arm matrices before a layer replaces the last skin
    // walk. The normal lookup still sees the unhidden pose for a CPU draw,
    // missing body texture or hidden arm.
    if let Some(hands) = hands
        && (m.extra.main_hand_id().is_some() || m.extra.off_hand_id().is_some())
        && custom_body.is_none()
        && m.skin_3d.is_none()
        && m.emote.is_none()
        && matches!(
            m.species(),
            Species::Zombie
                | Species::Husk
                | Species::Drowned
                | Species::Frostbite
                | Species::ZombieVillager
                | Species::Skeleton
                | Species::Stray
                | Species::Bogged
                | Species::Parched
                | Species::WitherSkeleton
                | Species::Piglin
                | Species::PiglinBrute
                | Species::ZombifiedPiglin
        )
    {
        for (off, item) in [
            (false, m.extra.main_hand_id()),
            (true, m.extra.off_hand_id()),
        ] {
            if item.is_some() {
                let left = m.main_arm_left() != off;
                hands.0[usize::from(left)] =
                    hand_base(m, model, base, &poses, &[], left, skin.as_deref())
                        .map(|t| posed_hand(m, &s, t, left));
            }
        }
    }
    // The worn armour's layers (and their emissive overlays, full bright).
    for (part, uv, color, layer_overlay, glows) in extra {
        let light = if *glows { FULL_BRIGHT } else { light };
        draw(part, base, &poses, *uv, *color, light, *layer_overlay, out);
    }
    // One Poses refilled for every layer (armour draws up to seven): it keeps
    // its maps' capacity. Only borrow from the pool when this mob actually has layers or swirl.
    let mut layer_poses = Option::<anim::PooledPoses>::None;
    let animated_body = custom_body
        .and_then(|c| c.animation.as_ref())
        .map(|_| (model.as_ref(), &*poses));
    let body_keys = [&*model_key, cem_key];
    let shown = shown_equipment();
    let hidden_stock = super::stock_layer_mask::hidden_stock_layers();
    let mut foil_slot = None;
    // The armour slot whose first base layer has drawn (the glint's layer).
    let mut armor_base_seen = [false; 6];
    for (i, layer) in all_layers.iter().enumerate() {
        let (custom, part): (Option<&super::cem::CemLayer>, &std::sync::Arc<Part>) =
            if custom_body.is_none() && m.skin_3d.is_none() && layer.model == model_key {
                let custom = (!cem.is_empty())
                    .then(|| cem.layer_of(&layer.model, m))
                    .flatten();
                match custom {
                    Some(c) => (Some(c), &c.model),
                    None if body_in_layers => (None, model),
                    None => continue,
                }
            } else {
                match resolve_layer(cem, m, &layer.model) {
                    Some(found) => found,
                    None => continue,
                }
            };
        // `layer.texture` stays the vanilla name (the villager hats below look for its
        // `/type/` folder).
        // A layer that borrows another's `.jem` for its geometry (the cat's collar from `cat`)
        // is an overlay on that model: its bones' own textures aren't its to paint.
        let paints =
            paints_with_jem(&all_layers, i, body_keys) && !custom.is_some_and(|c| c.borrowed);
        let texture = cem_texture(custom.filter(|_| paints), &layer.texture, atlas);
        let Some((drawn, uv)) = sprite(texture).or_else(|| Some((texture, atlas(texture)?))) else {
            continue;
        };
        // VillagerProfessionLayer: the type layer under a profession's full hat draws on
        // `noHatModel`, a model of its own, the others on the parent model.
        let type_hat_shown = if matches!(m.species(), Species::Villager | Species::ZombieVillager)
            && m.extra.villager_type.is_none()
            && let Some((folder, _variant)) = layer
                .texture
                .split_once("/type/")
                .or_else(|| layer.texture.split_once("/baby/"))
        {
            villager_client::type_hat_shown(
                &m.extra.profession,
                folder == "entity/zombie_villager",
                m.extra.variant,
            )
        } else {
            true
        };
        let reuse_body =
            custom.is_none() && custom_body.is_none() && std::sync::Arc::ptr_eq(part, model);
        let active_poses: &Poses = if reuse_body && type_hat_shown {
            // A layer over the body's own model with its hat visible (spider eyes,
            // villager profession/level, collars): reuse body_poses directly with zero copy.
            body_poses
        } else {
            let lp = layer_poses.get_or_insert_with(Poses::pooled);
            if reuse_body {
                lp.copy_from(&poses);
            } else {
                pose_layer(
                    animated_body,
                    &layer.model,
                    part,
                    custom,
                    m,
                    alpha,
                    &s,
                    data,
                    skin.as_deref(),
                    lp,
                );
            }
            if !type_hat_shown {
                lp.visible("head", false);
            }
            &*lp
        };
        let light = if layer.full_bright {
            FULL_BRIGHT
        } else {
            light
        };
        // EquipmentLayerRenderer draws armour with OverlayTexture.NO_OVERLAY: never
        // the hurt tint. The glint (`armor_glint_overlays`) goes on the first
        // base layer when the piece has no trim, and on the trim layer.
        let overlay = match armor_slot(&layer.model) {
            Some(slot) if super::gear::enchanted(m, slot) => {
                let trim_visible = layer.worn.is_none_or(|worn_slot| {
                    !shown.hides(worn_slot, mod_api::EquipmentRenderPart::Trim)
                        && super::stock_layer_mask::armor_layer_slot(worn_slot)
                            .is_none_or(|aslot| hidden_stock.armor_visibility(aslot).1)
                });
                // A mod's trim no pack has adds no trim layer: the glint stays on the armour.
                let trimmed = super::gear::trimmed(m, slot)
                    && (shown_appearance().is_none()
                        || all_layers.iter().any(|l| {
                            armor_slot(&l.model) == Some(slot)
                                && l.texture.starts_with("horizon/trim/")
                                // A trim asked for this frame is in the atlas the next.
                                && atlas(&l.texture).is_some()
                        }));
                let (base, trim) = armor_glint_overlays(true, trimmed && trim_visible);
                if layer.texture.starts_with("horizon/trim/") {
                    trim
                } else if armor_base_seen[slot] {
                    0
                } else {
                    armor_base_seen[slot] = true;
                    base
                }
            }
            Some(_) => 0,
            None => overlay,
        };
        // What it wears, as a mod's `render_worn_equipment` and hidden stock layers let it be drawn.
        let (color, overlay) = match layer.worn {
            Some(slot) => {
                let base_part = mod_api::EquipmentRenderPart::Base;
                // The armour's trim layer ([`humanoid_armor`]) also hides on its own.
                let trim = layer.texture.starts_with("horizon/trim/");
                if trim && shown.hides(slot, mod_api::EquipmentRenderPart::Trim) {
                    continue;
                }
                if let Some(armor_slot) = super::stock_layer_mask::armor_layer_slot(slot) {
                    let (show_base, show_trim, show_glint) =
                        hidden_stock.armor_visibility(armor_slot);
                    if trim && !show_trim {
                        continue;
                    }
                    if !trim && !show_base {
                        if overlay == ARMOR_GLINT
                            && foil_slot != Some(slot)
                            && show_glint
                            && !shown.hides(slot, base_part)
                            && !shown.hides(slot, mod_api::EquipmentRenderPart::Glint)
                        {
                            (
                                tinted(layer.color, shown.tint_color(slot)),
                                ARMOR_GLINT_ONLY,
                            )
                        } else {
                            continue;
                        }
                    } else {
                        let overlay = if overlay == ARMOR_GLINT && !show_glint {
                            0
                        } else {
                            overlay
                        };
                        match shown_draw(&shown, slot, base_part, layer.color, overlay) {
                            Some(color_and_overlay) => color_and_overlay,
                            None => continue,
                        }
                    }
                } else {
                    match shown_draw(&shown, slot, base_part, layer.color, overlay) {
                        Some(color_and_overlay) => color_and_overlay,
                        None => continue,
                    }
                }
            }
            None => (layer.color, overlay),
        };
        if matches!(overlay, ARMOR_GLINT | ARMOR_GLINT_ONLY) {
            foil_slot = layer.worn;
        }
        // The `.jem`'s bones with a texture of their own draw in it on the layer the file is
        // for, and not at all on an overlay that keeps its own texture over the model (EMF
        // leaves them out of the layers drawn over the main model).
        let textured = part_textures(custom, &part_uv);
        let mut layer_painters = Vec::new();
        let mut split = Option::<anim::PooledPoses>::None;
        let main_poses: &Poses = if textured.is_empty() {
            active_poses
        } else {
            painters(part, &textured, &mut layer_painters);
            let sp = split.get_or_insert_with(Poses::pooled);
            only_painted_by(part, &layer_painters, None, active_poses, sp);
            &*sp
        };
        let base = layer_base(layer, base);
        let start = out.len();
        let first_job = skin.as_deref().map(|skin| skin.frame.jobs.len());
        put(
            &mut skin,
            part,
            base,
            main_poses,
            uv,
            layer.scroll,
            color,
            light,
            overlay,
            out,
        );
        if overlay != ARMOR_GLINT_ONLY
            && let Some(glow) = emissive_uv(drawn)
        {
            put(
                &mut skin,
                part,
                base,
                main_poses,
                glow,
                layer.scroll,
                color,
                FULL_BRIGHT,
                0,
                out,
            );
        }
        if paints && !textured.is_empty() {
            let mut painted = Poses::pooled();
            for (j, bone) in textured.iter().enumerate() {
                let Some(bone_uv) = bone.uv else { continue };
                only_painted_by(part, &layer_painters, Some(j), active_poses, &mut painted);
                put(
                    &mut skin,
                    part,
                    base,
                    &painted,
                    bone_uv,
                    layer.scroll,
                    color,
                    light,
                    overlay,
                    out,
                );
                if overlay != ARMOR_GLINT_ONLY
                    && let Some(glow) = bone.glow
                {
                    put(
                        &mut skin,
                        part,
                        base,
                        &painted,
                        glow,
                        layer.scroll,
                        color,
                        FULL_BRIGHT,
                        0,
                        out,
                    );
                }
            }
        }
        if translucent_layer(m, layer) {
            mark_oit(&mut out[start..]);
        }
        // The same marks on what the GPU path posed of the layer (only eyes
        // layers get there among the marked ones): the tags in the overlay word,
        // no normal.
        if let (Some(skin), Some(first)) = (skin.as_deref_mut(), first_job) {
            let tagged = translucent_layer(m, layer);
            let eyes = layer.full_bright && m.species() != Species::Warden;
            for job in &mut skin.frame.jobs[first..] {
                if tagged {
                    job.overlay |= crate::gfx::OIT_ENTITY;
                }
                if eyes {
                    job.overlay |= u32::from(EYES_TIER) << 16;
                    job.mode |= crate::gfx::entity_skin::SkinJob::FLAT_MODEL;
                }
            }
        }
        // The eyes render type's glowing eyes also shine in HDR output, at
        // `EYES_TIER` in the overlay's high bits (entity.wgsl hdr_entity_mark).
        if layer.full_bright && m.species() != Species::Warden {
            for vertex in &mut out[start..] {
                vertex.normal = [0; 4];
                vertex.layer |= u32::from(EYES_TIER) << 16;
            }
        }
        // The warden's heart and spots shine too, by how far their layers have faded in.
        if layer.full_bright && m.species() == Species::Warden {
            for vertex in &mut out[start..] {
                vertex.layer |= u32::from(EYES_TIER) << 16;
            }
        }
    }
    if armor_only {
        return;
    }
    // EnergySwirlLayer: the armour model, additive, scrolling over the sprite.
    if let Some((model, texture, x_offset)) = energy_swirl(m, s.age)
        && let Some((custom, part)) = resolve_layer(cem, m, model)
        && let Some((_, [u0, v0, u1, v1])) = {
            let texture = cem_texture(custom, texture, atlas);
            sprite(texture).or_else(|| Some((texture, atlas(texture)?)))
        }
    {
        let lp = layer_poses.get_or_insert_with(Poses::pooled);
        pose_layer(
            None,
            model,
            part,
            custom,
            m,
            alpha,
            &s,
            data,
            skin.as_deref(),
            lp,
        );
        // `RenderTypes.energySwirl`'s texture offset, as the sprite-local UV.
        let (du, dv) = (x_offset % 1.0, s.age * 0.01 % 1.0);
        let start = out.len();
        draw(
            part,
            base,
            lp,
            [du, dv, 1.0 + du, 1.0 + dv],
            crate::breaking::stage_light([u1 - u0, v1 - v0]),
            crate::breaking::stage_light([u0, v0]),
            crate::gfx::ENERGY_SWIRL_OVERLAY,
            out,
        );
        // No lighting: the colour bytes carry the sprite's size (fs_energy_swirl).
        for vertex in &mut out[start..] {
            vertex.normal = [0; 4];
        }
    }
    if shell_last {
        draw_body(out, &mut skin);
    }
}
/// `EnergySwirlLayer`'s model, texture and `xOffset(t)` for a charged creeper
/// (`CreeperPowerLayer`) or a powered wither (`WitherArmorLayer`); `t` is `ageInTicks`.
fn energy_swirl(m: &Mob, t: f32) -> Option<(&'static str, &'static str, f32)> {
    match m.species() {
        Species::Creeper if m.extra.charged => {
            Some(("creeper#armor", "entity/creeper/creeper_armor", t * 0.01))
        }
        Species::Wither if super::wither::powered(m) => Some((
            "wither#armor",
            "entity/wither/wither_armor",
            (t * 0.02).mcos() * 3.0,
        )),
        _ => None,
    }
}
/// The equipment slot of a `HumanoidArmorLayer` model (`zombie#helmet`).
fn armor_slot(model: &str) -> Option<usize> {
    Some(match model.rsplit('#').next()? {
        "helmet" => super::gear::HEAD,
        "chestplate" => super::gear::CHEST,
        "leggings" => super::gear::LEGS,
        "boots" => super::gear::FEET,
        _ => return None,
    })
}
/// Render with a fixed texture rect (the earlier API).
pub fn render_single(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    uv: [f32; 4],
    light: u32,
    out: &mut Vec<Vertex>,
) {
    let base = base_transform(m, alpha, camera);
    let overlay = body_overlay(m, alpha);
    let s = anim::state(m, alpha);
    let model = m.kind.model.clone();
    let mut poses = Poses::new(&model);
    anim::setup(m, &s, &mut poses, &std::collections::HashMap::new());
    draw(&model, base, &poses, uv, 0xFFFF_FFFF, light, overlay, out);
}

/// The transform of a named part (ModelPart.translateAndRotate down the tree):
/// the first part of that name, depth first.
pub fn part_matrix(
    part: &Part,
    parent: glam::Mat4,
    poses: &Poses,
    name: &str,
    x_offset: f32,
) -> Option<glam::Mat4> {
    /// A part and the parts above it.
    struct Chain<'a> {
        part: &'a Part,
        above: Option<&'a Chain<'a>>,
    }
    // Matrices are composed only once the part is found, and only down to it:
    // an armed crowd asks for each arm every frame.
    fn compose(chain: &Chain, parent: glam::Mat4, poses: &Poses, x_offset: f32) -> glam::Mat4 {
        let parent = chain
            .above
            .map_or(parent, |above| compose(above, parent, poses, 0.0));
        let mut p = poses.pose(chain.part);
        p[0] += x_offset;
        parent
            * glam::Mat4::from_translation(glam::Vec3::new(p[0], p[1], p[2]) / 16.0)
            * glam::Mat4::from_quat(glam::Quat::from_euler(
                glam::EulerRot::ZYX,
                p[5],
                p[4],
                p[3],
            ))
            * glam::Mat4::from_scale(glam::Vec3::new(p[6], p[7], p[8]))
    }
    fn find(
        chain: Chain,
        parent: glam::Mat4,
        poses: &Poses,
        name: &str,
        x_offset: f32,
    ) -> Option<glam::Mat4> {
        if chain.part.name == name {
            return Some(compose(&chain, parent, poses, x_offset));
        }
        chain.part.children.iter().find_map(|part| {
            let below = Chain {
                part,
                above: Some(&chain),
            };
            find(below, parent, poses, name, x_offset)
        })
    }
    let root = Chain { part, above: None };
    find(root, parent, poses, name, x_offset)
}
/// The first part named `name`, depth first.
pub(super) fn find_part<'a>(part: &'a Part, name: &str) -> Option<&'a Part> {
    if part.name == name {
        return Some(part);
    }
    part.children.iter().find_map(|c| find_part(c, name))
}
/// The matrix up to a part that declares an item anchor (`attachments` in the pack's file,
/// EMF's `EMFAttachment`): the walk the positioner takes — every part on the way applies its
/// pose, like `part_matrix` — then the anchor's own offset, in model pixels.
fn attachment_matrix(
    part: &Part,
    parent: glam::Mat4,
    poses: &Poses,
    anchors: &[(String, String, [f32; 3])],
    key: &str,
) -> Option<glam::Mat4> {
    if anchors.is_empty() {
        return None;
    }
    let p = poses.pose(part);
    let m = parent
        * glam::Mat4::from_translation(glam::Vec3::new(p[0], p[1], p[2]) / 16.0)
        * glam::Mat4::from_quat(glam::Quat::from_euler(
            glam::EulerRot::ZYX,
            p[5],
            p[4],
            p[3],
        ))
        * glam::Mat4::from_scale(glam::Vec3::new(p[6], p[7], p[8]));
    if let Some((_, _, [x, y, z])) = anchors
        .iter()
        .find(|(bone, kind, _)| *kind == key && part.name == *bone)
    {
        return Some(m * glam::Mat4::from_translation(glam::Vec3::new(*x, *y, *z) / 16.0));
    }
    part.children
        .iter()
        .find_map(|c| attachment_matrix(c, m, poses, anchors, key))
}
/// `AllayModel.translateToHand`: the root and body, then the right arm's
/// pitch, a 0.7 scale and a shift. Both hands use the right arm's pitch.
fn allay_hand(model: &Part, base: glam::Mat4, poses: &Poses) -> Option<glam::Mat4> {
    let body = part_matrix(model, base, poses, "body", 0.0)?;
    let x_rot = poses.pose(find_part(model, "right_arm")?)[3];
    Some(
        body * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0625, 0.1875))
            * glam::Mat4::from_rotation_x(x_rot)
            * glam::Mat4::from_scale(glam::Vec3::splat(0.7))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0625, 0.0, 0.0)),
    )
}
/// The hand of a mob in model space, up to the item's own transform
/// (`ItemInHandLayer.submitArmWithItem`).
fn hand_base(
    m: &Mob,
    model: &Part,
    base: glam::Mat4,
    poses: &Poses,
    anchors: &[(String, String, [f32; 3])],
    left: bool,
    skin: Option<&super::skin::Skin>,
) -> Option<glam::Mat4> {
    // A pack's `attachments` anchor (`right_handheld_item`...) replaces the whole hand
    // anchor: the walk to the part that declares it and its offset, none of the vanilla
    // hand's own transforms — EMF's one-off override during `translateToHand`. Without one
    // the vanilla anchor stays.
    if let Some(t) = attachment_matrix(
        model,
        base,
        poses,
        anchors,
        if left {
            "left_handheld_item"
        } else {
            "right_handheld_item"
        },
    ) {
        return Some(t);
    }
    let skeleton = matches!(
        m.species(),
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::WitherSkeleton
    );
    let arm = if left { "left_arm" } else { "right_arm" };
    // `SkeletonModel.translateToHand` shifts the arm by 1, `PlayerModel.translateToHand`
    // by 0.5 for slim arms: the hand is the middle of the arm.
    let offset = if skeleton {
        if left { -1.0 } else { 1.0 }
    } else if avatar(m) && m.slim {
        if left { -0.5 } else { 0.5 }
    } else {
        0.0
    };
    let mut t = if m.species() == Species::Allay {
        allay_hand(model, base, poses)?
    } else {
        skin.and_then(|skin| skin.arm_matrix(model, base, poses, left, offset))
            .or_else(|| part_matrix(model, base, poses, arm, offset))?
    };
    // A bent arm (`set_player_pose`) carries the item on its forearm, about the arm's own
    // joint: the hand's offset stays the one the arm gives it.
    if avatar(m) {
        let limb = &super::LIMBS[usize::from(left)];
        if let Some(lower) = poses.pose_of(limb.half)
            && lower != find_part(model, limb.half).map_or(lower, |p| p.pose)
        {
            let arm_m = part_matrix(model, base, poses, arm, 0.0)?;
            // A zero scale (the arm's or the whole model's) leaves no arm to turn about: the
            // matrix has no inverse, and the item stays where the arm has it.
            let inverse = arm_m.inverse();
            if inverse.is_finite() {
                t = arm_m * posed(glam::Mat4::IDENTITY, lower) * inverse * t;
            }
        }
    }
    if m.species() == Species::Vex {
        // `VexModel.translateToHand`: the held item is drawn at 0.55 scale.
        t *= glam::Mat4::from_scale(glam::Vec3::splat(0.55));
        t *= glam::Mat4::from_translation(glam::Vec3::new(
            if left { -0.046_875 } else { 0.046_875 },
            -0.156_25,
            0.078_125,
        ));
    }
    if m.species() == Species::CopperGolem {
        // `CopperGolemModel.translateToHand`: a still golem holds the item
        // across the arm, a working one scaled down in front of it.
        if m.extra.variant3 == super::copper_golem::IDLE {
            t *= glam::Mat4::from_rotation_y((if left { 90.0f32 } else { -90.0 }).to_radians())
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 0.125));
        } else {
            t *= glam::Mat4::from_scale(glam::Vec3::splat(0.55))
                * glam::Mat4::from_translation(glam::Vec3::new(-0.125, 0.3125, -0.1875));
        }
    }
    let (ox, oy, oz) = if m.is_baby() {
        (0.0, 1.0, -4.5)
    } else {
        (1.0, 2.0, -10.0)
    };
    t *= glam::Mat4::from_rotation_x((-90.0f32).to_radians()) * glam::Mat4::from_rotation_y(PI);
    t *= glam::Mat4::from_translation(glam::Vec3::new(
        if left { -ox } else { ox } / 16.0,
        oy / 16.0,
        oz / 16.0,
    ));
    Some(t)
}
/// The transform of one of a mob's model parts, in camera space
/// (`ModelPart.translateAndRotate` down the tree).
pub fn part_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    part: &str,
) -> Option<glam::Mat4> {
    scaled_part_transform(m, alpha, camera, data, part, glam::Vec3::ONE)
}
/// [`part_transform`] under a layer's own scale before the model's root, as
/// `CustomHeadLayer.submit` scales by its `Transforms` (`horizontalScale`,
/// `verticalScale`, `horizontalScale`) before `root().translateAndRotate`.
pub fn scaled_part_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    part: &str,
    scale: glam::Vec3,
) -> Option<glam::Mat4> {
    let base = base_transform(m, alpha, camera) * glam::Mat4::from_scale(scale);
    let (model, poses, _) = posed_body(m, alpha, data);
    part_matrix(&model, base, &poses, part, 0.0)
}
/// `PlayerItemInHandLayer.renderItemHeldToEye` up to the item: the root and
/// the head with its pitch clamped to -30 to 90 degrees, `translateToHead`
/// (`CustomHeadLayer.translateToHead`), then the hand's side of the eye.
pub fn held_to_eye_matrix(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    left: bool,
) -> Option<glam::Mat4> {
    use glam::{Mat4, Vec3};
    let base = base_transform(m, alpha, camera);
    let (model, mut poses, _) = posed_body(m, alpha, data);
    let pitch =
        poses.get("head")[3].clamp(-std::f32::consts::FRAC_PI_6, std::f32::consts::FRAC_PI_2);
    poses.xrot("head", pitch);
    let head = part_matrix(&model, base, &poses, "head", 0.0)?;
    let side = if left { -2.5 / 16.0 } else { 2.5 / 16.0 };
    Some(
        head * Mat4::from_translation(Vec3::new(0.0, -0.25, 0.0))
            * Mat4::from_rotation_y(std::f32::consts::PI)
            * Mat4::from_scale(Vec3::new(0.625, -0.625, -0.625))
            * Mat4::from_translation(Vec3::new(side, -0.0625, 0.0)),
    )
}
/// `FoxHeldItemLayer`: the item sits at the head's position under the render
/// state's head roll, yaw and pitch (not the posed head's, which differ while
/// it sleeps), pushed out to the mouth.
fn fox_item_transform(m: &Mob, alpha: f32, camera: glam::DVec3, data: &MobData) -> glam::Mat4 {
    use glam::{Mat4, Vec3};
    let s = anim::state(m, alpha);
    let (model, mut poses, anchors) = posed_body(m, alpha, data);
    let head = *poses.get("head");
    let fox = super::fox::pose(m, alpha);
    let baby = m.is_baby();
    let base = base_transform(m, alpha, camera);
    // A pack's `fox_item` anchor (Fresh Animations' fox declares one under its rebuilt
    // head) stands in for the head: EMF's `Mixin_Fox_BlockOffset` runs the positioner, the
    // walk from the model's root to the part that declares it and its offset, in place of
    // the layer's head translate, and drops the head roll, yaw and pitch after it. The baby
    // scale, the mouth offset and the item's upright turns apply either way.
    let anchor = attachment_matrix(&model, base, &poses, &anchors, "fox_item");
    let mut t = anchor.unwrap_or_else(|| {
        base * Mat4::from_translation(Vec3::new(head[0], head[1], head[2]) / 16.0)
    });
    if baby {
        t *= Mat4::from_scale(Vec3::splat(0.75));
    }
    if anchor.is_none() {
        t *= Mat4::from_rotation_z(fox.head_roll_angle)
            * Mat4::from_rotation_y(s.y_rot.to_radians())
            * Mat4::from_rotation_x(s.x_rot.to_radians());
    }
    let (x, y, z) = match (baby, fox.sleeping) {
        (true, true) => (0.4, 0.26, 0.15),
        (true, false) => (0.06, 0.26, -0.5),
        (false, true) => (0.46, 0.26, 0.22),
        (false, false) => (0.06, 0.27, -0.5),
    };
    t *= Mat4::from_translation(Vec3::new(x, y, z));
    t *= Mat4::from_rotation_x(90.0f32.to_radians());
    if fox.sleeping {
        t *= Mat4::from_rotation_z(90.0f32.to_radians());
    }
    t
}
/// `CrossedArmsItemLayer.applyTranslation`: `translateToArms`, then the item's
/// placement over the folded arms.
fn crossed_arms_matrix(model: &Part, base: glam::Mat4, poses: &Poses) -> Option<glam::Mat4> {
    let arms = part_matrix(model, base, poses, "arms", 0.0)?;
    Some(
        arms * glam::Mat4::from_rotation_x(0.75)
            * glam::Mat4::from_scale(glam::Vec3::splat(1.07))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.13, -0.34))
            * glam::Mat4::from_rotation_x(std::f32::consts::PI),
    )
}
/// The pose a mob's held item is submitted under (`ItemInHandLayer`:
/// `translateToHand`, then the hand offset; the item model adds its own
/// display transform), or `None` when the mob shows no held items.
pub fn held_item_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    left: bool,
) -> Option<glam::Mat4> {
    // PandaHoldsItemLayer: the main hand's item in its mouth.
    if m.species() == Species::Panda {
        return super::panda::item_offset(m, alpha)
            .filter(|_| !left)
            .map(|offset| base_transform(m, alpha, camera) * offset);
    }
    // FoxHeldItemLayer: the main hand's item in its mouth.
    if m.species() == Species::Fox {
        return (!left).then(|| fox_item_transform(m, alpha, camera, data));
    }
    // DolphinCarryingItemLayer: the main hand's item at the snout, lifted and
    // pulled in as the dolphin pitches (up or down) toward 60 degrees.
    if m.species() == Species::Dolphin {
        return (!left).then(|| {
            let pitch = anim::state(m, alpha).x_rot;
            let percent = pitch.abs() / 60.0;
            let offset = if pitch < 0.0 {
                glam::Vec3::new(0.0, 1.0 - percent * 0.5, -1.0 + percent * 0.5)
            } else {
                glam::Vec3::new(0.0, 1.0 + percent * 0.8, -1.0 + percent * 0.2)
            };
            base_transform(m, alpha, camera) * glam::Mat4::from_translation(offset)
        });
    }
    if !super::illager::shows_item(m) {
        return None;
    }
    // Species whose vanilla renderer adds no held-item layer (EndermanRenderer,
    // IronGolemRenderer, SnowGolemRenderer, WardenRenderer, CreakingRenderer)
    // never draw held items (#20924).
    if matches!(
        m.species(),
        Species::Enderman
            | Species::IronGolem
            | Species::SnowGolem
            | Species::Warden
            | Species::Creaking
    ) {
        return None;
    }
    let base = base_transform(m, alpha, camera);
    let s = anim::state(m, alpha);
    let (model, poses, anchors) = posed_body(m, alpha, data);
    // WitchItemLayer.applyTranslation: a potion is held at the nose, any other
    // item as CrossedArmsItemLayer holds it; only the main hand's item is drawn.
    if m.species() == Species::Witch {
        let item = m.extra.main_hand_id()?;
        if left != m.main_arm_left() {
            return None;
        }
        if super::witch::holds_potion(item) {
            let nose = part_matrix(&model, base, &poses, "nose", 0.0)?;
            return Some(
                nose * glam::Mat4::from_translation(glam::Vec3::new(0.0625, 0.25, 0.0))
                    * glam::Mat4::from_rotation_z(180.0f32.to_radians())
                    * glam::Mat4::from_rotation_x(140.0f32.to_radians())
                    * glam::Mat4::from_rotation_z(10.0f32.to_radians())
                    * glam::Mat4::from_rotation_x(180.0f32.to_radians()),
            );
        }
        return crossed_arms_matrix(&model, base, &poses);
    }
    // CrossedArmsItemLayer (villagers and wandering traders): the main hand's
    // item over the folded arms.
    if matches!(m.species(), Species::Villager | Species::WanderingTrader) {
        m.extra.main_hand_id()?;
        if left != m.main_arm_left() {
            return None;
        }
        return crossed_arms_matrix(&model, base, &poses);
    }
    let t = hand_base(m, &model, base, &poses, &anchors, left, None)?;
    Some(posed_hand(m, &s, t, left))
}

fn posed_hand(m: &Mob, s: &anim::State, mut t: glam::Mat4, left: bool) -> glam::Mat4 {
    // ItemInHandLayer: a STAB swing of this arm thrusts its item out
    // (SpearAnimations.thirdPersonAttackItem, the main hand's forward
    // movement), and a spear in use moves with it (ArmPose.SPEAR's
    // animateUseItem).
    use horizon_items::equipment::{MAINHAND, OFFHAND};
    let kinetic = |slot| (m.extra.slot_stack(slot)).and_then(crate::spear::timing);
    let swing_left = m.extra.swing_right_arm.map_or(m.main_arm_left(), |r| !r);
    if m.extra.swing_stab && swing_left == left {
        let forward = kinetic(MAINHAND).map_or(0.0, |k| k.forward_movement);
        t *= crate::spear::third_person_attack_item(s.swing, forward);
    }
    let off_hand = left != m.main_arm_left();
    if super::spear_use::is_using_item(m)
        && m.extra.using_off_hand == off_hand
        && let Some(kinetic) = kinetic(if off_hand { OFFHAND } else { MAINHAND })
    {
        let time_held = m.extra.using_item as f32 + s.partial;
        t *= crate::spear::third_person_use_item(&kinetic, time_held, s.swing, 0.0, !left);
    }
    t
}

/// `ArmedEntityRenderState.extractArmedEntityRenderState`: each arm's item
/// model reads the stack held by that arm: each hand has its own slot, so
/// the off hand never inherits the main hand's item or components.
pub fn held_item_stack(extra: &super::Extra, off_hand: bool) -> Option<crate::items::ItemStack> {
    use horizon_items::equipment::{MAINHAND, OFFHAND};
    extra
        .slot_stack(if off_hand { OFFHAND } else { MAINHAND })
        .cloned()
}

#[cfg(test)]
fn empty_mob_data() -> MobData {
    MobData {
        states: Vec::new(),
        placements: Default::default(),
        heightmaps: Default::default(),
        animations: Default::default(),
        biome_tags: Default::default(),
        entity_tags: Default::default(),
        villager_hats: Default::default(),
        cem: Default::default(),
        random_textures: Default::default(),
        emissive: Default::default(),
        blinks: Default::default(),
        pois: Default::default(),
        species_placements: Default::default(),
        resolved: Default::default(),
        mod_spawns: Default::default(),
    }
}

#[cfg(test)]
fn test_models() -> Option<(std::path::PathBuf, super::MobTypes)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-models.json").exists() {
        return None;
    }
    let types = super::MobTypes::load(&root).unwrap();
    Some((root, types))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mod's tint multiplies a cow's white body while its scope lasts, the see-through body of
    /// an invisible teammate too, and leaves with the scope.
    #[test]
    fn a_mods_tint_multiplies_the_body_colour_while_it_is_held() {
        let cow = Mob::new(
            1,
            crate::mobs::sensor_scan_tests::kind(),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        assert_eq!(body_color(&cow, 0.0), 0xFFFF_FFFF);
        assert_eq!(translucent_body_color(&cow, 0.0), 0x26FF_FFFF);
        {
            // ARGB a 0x80, r 0xFF, g 0x40, b 0; packed ABGR as vertices carry it.
            let _tint = ModelTintScope::enter(0x80FF_4000);
            assert_eq!(body_color(&cow, 0.0), 0x8000_40FF);
            // 0x26 * 0x80 / 255 = 0x13.
            assert_eq!(translucent_body_color(&cow, 0.0), 0x1300_40FF);
        }
        assert_eq!(body_color(&cow, 0.0), 0xFFFF_FFFF);
    }

    #[test]
    fn unknown_hidden_parts_report_once_per_kind_and_name() {
        let mut reports = HiddenPartReports::default();
        assert!(reports.first("minecraft:cow", "nose"));
        for _ in 0..10 {
            assert!(!reports.first("minecraft:cow", "nose"));
        }
        assert!(reports.first("minecraft:pig", "nose"));
        assert!(reports.first("minecraft:cow", "hat_rim"));
        assert!(!reports.first("minecraft:pig", "nose"));
        assert!(!reports.first("minecraft:cow", "hat_rim"));
        assert_eq!(reports.count, 3);

        for i in 3..HiddenPartReports::LIMIT {
            assert!(reports.first("minecraft:cow", &format!("part_{i}")));
        }
        assert!(!reports.first("minecraft:cow", "over_budget"));
        assert!(!reports.first("minecraft:sheep", "nose"));
        assert!(!reports.first("minecraft:cow", "nose"));
        assert_eq!(reports.count, HiddenPartReports::LIMIT);
        assert_eq!(reports.names.len(), 2);
    }

    #[test]
    fn profession_texture_preserves_nested_namespaces() {
        assert_eq!(
            villager_client::profession_texture("entity/villager", "minecraft:farmer"),
            "entity/villager/profession/farmer"
        );
        assert_eq!(
            villager_client::profession_texture(
                "entity/zombie_villager",
                "example:nested/engineer"
            ),
            "example:entity/zombie_villager/profession/nested/engineer"
        );
    }

    #[test]
    fn fallback_age_scale_keeps_sulfur_cubes_and_scales_always_baby_creepers() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:sulfur_cube".into();
        kind.species = Species::SulfurCube;
        kind.baby_scale = 0.5;
        let mut natural = crate::mobs::Mob::new(
            1,
            std::sync::Arc::new(kind.clone()),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        natural.extra.age = -1;
        assert!(natural.is_baby());
        assert_eq!(builtin_age_scale(&natural), 1.0);
        kind.always_baby = true;
        let always = crate::mobs::Mob::new(
            2,
            std::sync::Arc::new(kind),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        assert!(always.is_baby());
        assert_eq!(builtin_age_scale(&always), 1.0);

        let mut creeper = (*crate::mobs::sensor_scan_tests::kind()).clone();
        creeper.id = "minecraft:creeper".into();
        creeper.species = Species::Creeper;
        creeper.baby_scale = 0.5;
        creeper.always_baby = true;
        let creeper = crate::mobs::Mob::new(
            3,
            std::sync::Arc::new(creeper),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        assert_eq!(builtin_age_scale(&creeper), 0.5);
    }

    /// A zombie whose model is a humanoid built here (head with its hat, body, arms, legs: one
    /// face each), and empty mob data: what the posed-parts tests draw, without `.local`.
    fn humanoid_zombie() -> (Mob, MobData) {
        let cube = |x: f32| serde_json::json!({ "pose": [x, 0.0, 0.0], "polygons": [[[x, 0.0, 0.0, 0.0, 0.0], [x + 1.0, 0.0, 0.0, 1.0, 0.0], [x + 1.0, 1.0, 0.0, 1.0, 1.0], [x, 1.0, 0.0, 0.0, 1.0]]] });
        let mut head = cube(0.0);
        head["children"] = serde_json::json!({ "hat": cube(0.0) });
        let model = serde_json::json!({ "children": {
            "head": head, "body": cube(0.0), "right_arm": cube(-5.0), "left_arm": cube(5.0),
            "right_leg": cube(-2.0), "left_leg": cube(2.0),
        }});
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = Species::Zombie;
        kind.anim = super::super::Anim::Zombie;
        kind.model = std::sync::Arc::new(Part::parse("root", &model));
        let mut mob = Mob::new(
            1,
            std::sync::Arc::new(kind),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        mob.age = 37;
        let data = empty_mob_data();
        (mob, data)
    }

    #[test]
    fn cem_zombie_armor_follows_the_animated_body_unless_it_animates_itself() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        use std::sync::Arc;
        let (mut mob, data) = humanoid_zombie();
        let kind = Arc::make_mut(&mut mob.kind);
        for layer in ["main", "helmet", "chestplate", "leggings", "boots"] {
            kind.layers
                .insert(format!("zombie#{layer}"), kind.model.clone());
        }
        let source = ResourceSource::indexed([
            ("assets/minecraft/optifine/cem/zombie.jem".into(), Resource::bytes(br#"{"models":[
                {"part":"root","attach":true,"animations":[{"root.tx":"8","head.ty":"4",
                "body.rz":"1","left_arm.rx":"1","right_arm.sx":"2","right_leg.tx":"6","left_leg.tz":"3"}]}
            ]}"#.to_vec())),
            ("assets/minecraft/optifine/cem/zombie_boots.jem".into(), Resource::bytes(br#"{"models":[
                {"part":"root","attach":true,"animations":[{"root.tx":"-8"}]}
            ]}"#.to_vec())),
        ].into());
        let types = [("minecraft:zombie".into(), mob.kind.clone())].into();
        *data.cem.write().unwrap() = Arc::new(crate::mobs::cem::CemModels::load(&source, &types));
        let gold = [("entity/equipment/humanoid/gold".to_owned(), None)];
        let worn = WornArmor {
            armor: std::array::from_fn(|_| {
                Some(WornPiece {
                    layers: &gold,
                    trim: None,
                })
            }),
            body: None,
        };
        let mut out = Vec::new();
        render_with(
            &mob,
            0.5,
            glam::DVec3::ZERO,
            &|_| Some([0., 0., 1., 1.]),
            0xf0f0,
            &data,
            &worn,
            &[],
            &mut out,
        );
        // All five meshes start identical. Compare the vertices actually drawn.
        assert_eq!(out.len(), 5 * 7 * 4);
        let (meshes, _) = out.as_chunks::<{ 7 * 4 }>();
        let body = &meshes[0];
        for layer in &meshes[1..4] {
            for (vertex, armor) in body.iter().zip(layer) {
                // Vanilla's VIEW_OFFSET_Z_LAYERING moves equipment toward the camera.
                let expected = glam::Vec3::from_array(vertex.pos) * (4095.0 / 4096.0);
                assert!(glam::Vec3::from_array(armor.pos).abs_diff_eq(expected, 2e-6));
            }
        }
        // The boots' own root translation places the torso half a block left.
        assert!((meshes[4][0].pos[0] + 0.5 * (4095.0 / 4096.0)).abs() < 2e-6);
    }

    #[test]
    fn cem_baby_leggings_keep_their_pivot_and_rotate_the_waist_with_the_body() {
        let model = |y| {
            Part::parse(
                "root",
                &serde_json::json!({"children": {
                    "body": {"pose": [0, y, 0]}, "waist": {"pose": [0, 19, 0]}
                }}),
            )
        };
        // BabyZombieModel and HumanoidModel.createBabyArmorMesh.
        let body = model(17.5);
        let armor = model(18.0);
        let mut source = Poses::new(&body);
        *source.get("body") = [1., 18.5, 3., 0., 0., PI / 2., 1., 2., 1.];
        let mut target = Poses::new(&armor);
        pose_armor(&body, &source, &armor, &mut target);
        assert_eq!(target.get("body")[..3], [1., 19., 3.]);
        // One pixel down, doubled and turned a quarter turn, is two left.
        let waist = target.get("waist");
        assert!(glam::Vec3::from_slice(waist).abs_diff_eq(glam::vec3(-1., 19., 3.), 1e-5));
        assert_eq!(waist[3..], [0., 0., PI / 2., 1., 2., 1.]);
    }

    // The mods' post hooks' posed parts are kept from the body's own draw, on every entry the game draws
    // a mob or player through (CPU, GPU, layers only), and keeping them changes nothing drawn
    // (arismoko/horizon#2060, arismoko/horizon#2464).
    include!("render_pose_tests.rs");

    /// A part `render_player_pre` hid leaves the body, after Skin Customization, while the armour
    /// layered on it keeps the part (arismoko/horizon#2060, part 2).
    #[test]
    fn a_hidden_part_leaves_the_body_but_not_its_armour() {
        let (mob, data) = humanoid_zombie();
        let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
        let armour = mob.kind.model.clone();
        let extra = [(&*armour, [0.0, 0.0, 1.0, 1.0], 0xFFFF_FFFF, 0, false)];
        let hide = |parts: &[mod_api::HumanoidPart]| {
            let mut hidden = mod_api::HiddenParts::default();
            parts.iter().for_each(|part| hidden.hide(*part));
            hidden
        };
        let draw_parts = |hidden: mod_api::HiddenParts,
                          extra: &[(&Part, [f32; 4], u32, u32, bool)]| {
            let (mut out, mut parts) = (Vec::new(), None);
            render_with_hidden(
                &mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &Default::default(),
                extra,
                hidden,
                Some(&mut parts),
                &mut out,
            );
            (out.len(), parts.expect("a humanoid"))
        };
        let draw =
            |hidden, extra: &[(&Part, [f32; 4], u32, u32, bool)]| draw_parts(hidden, extra).0;
        let whole = draw(hide(&[]), &[]);
        let one_face = 4;
        assert_eq!(
            draw(hide(&[mod_api::HumanoidPart::RightArm]), &[]),
            whole - one_face
        );
        assert_eq!(
            draw(hide(&[mod_api::HumanoidPart::Head]), &[]),
            whole - 2 * one_face,
            "the head's child, the hat, goes with it"
        );
        assert_eq!(
            draw(hide(&[]), &extra),
            2 * whole,
            "the armour layer copies every part"
        );
        assert_eq!(
            draw(hide(&[mod_api::HumanoidPart::RightArm]), &extra),
            2 * whole - one_face,
            "only the body loses the arm"
        );

        // `render_living_post` reads the parts as the body drew them: the hidden arm doesn't draw, and
        // nothing else changed (arismoko/horizon#2464).
        let (_, shown) = draw_parts(hide(&[]), &[]);
        let (_, armless) = draw_parts(hide(&[mod_api::HumanoidPart::RightArm]), &[]);
        for part in mod_api::HumanoidPart::ALL {
            let (a, b) = (shown.get(part), armless.get(part));
            if part == mod_api::HumanoidPart::RightArm {
                let (a, b) = (a.unwrap(), b.unwrap());
                assert!(a.visible && !b.visible, "the hidden arm doesn't draw");
                assert_eq!(a.pose, b.pose, "still posed where vanilla posed it");
            } else {
                assert_eq!(a, b, "{part:?}");
            }
        }
    }

    /// A mod's `render_worn_appearance`: inside its scope an armour slot is drawn from a copy
    /// of the worn stack with the dye, trim or item replaced, slot by slot; the worn stack
    /// is never written, and outside the scope it is drawn as it is.
    #[test]
    fn an_appearance_scope_replaces_what_an_armour_slot_is_drawn_from() {
        use mod_api::{EquipmentRenderSlot as Worn, TrimAppearance, WornAppearance};
        let mut worn = horizon_client::items::ItemStack::new("minecraft:leather_helmet", 1);
        worn.data_mut().dyed_color = Some(0x10_10_10);
        worn.enchant("minecraft:protection", 1);
        let before = worn.clone();
        assert!(matches!(
            drawn_armor(0, &worn),
            std::borrow::Cow::Borrowed(_)
        ));
        let mut appearance = WornAppearance::new();
        appearance.set_dye(Worn::Head, 0xF0_E0_D0).unwrap();
        appearance
            .set_trim(
                Worn::Head,
                TrimAppearance::new("minecraft:gold", "minecraft:coast"),
            )
            .unwrap();
        appearance
            .set_item(Worn::Chest, "minecraft:iron_chestplate")
            .unwrap();
        {
            let _scope = AppearanceScope::enter(appearance);
            let head = drawn_armor(0, &worn);
            let data = head.extra.as_ref().unwrap();
            assert_eq!(&*head.item, "minecraft:leather_helmet");
            assert_eq!(
                data.dyed_color,
                Some(0xF0_E0_D0),
                "replaced, not multiplied"
            );
            assert!(data.trim.is_some());
            let chest = drawn_armor(1, &worn);
            assert_eq!(&*chest.item, "minecraft:iron_chestplate");
            let data = chest.extra.as_ref().unwrap();
            assert_eq!(data.dyed_color, None, "the drawn item's own colour");
            assert!(
                !data.enchantments.is_empty(),
                "the worn stack's glint stays"
            );
            assert!(matches!(
                drawn_armor(2, &worn),
                std::borrow::Cow::Borrowed(_)
            ));
            let trims = take_appearance_trims();
            assert_eq!(trims.len(), 1);
            assert!(!trims[0].1, "not the leggings");
        }
        assert!(matches!(
            drawn_armor(0, &worn),
            std::borrow::Cow::Borrowed(_)
        ));
        assert!(worn == before, "the worn stack is never written");
    }

    /// A mod's `render_worn_equipment` (horizon-rust/horizon#11072): inside its scope a mob's
    /// worn armour is left out, drawn without its glint or tinted, slot by slot, while the body
    /// and the other slots draw as before; outside it everything draws again.
    #[test]
    fn an_equipment_scope_hides_unglints_and_tints_a_mobs_armour() {
        use horizon_items::equipment::{FEET, HEAD};
        use mod_api::{EquipmentRender, EquipmentRenderPart as Drawn, EquipmentRenderSlot as Worn};
        let (zombie, data) = humanoid_zombie();
        let mut kind = (*zombie.kind).clone();
        // The armour models: the body's own, one face a part.
        for layer in ["zombie#helmet", "zombie#boots"] {
            kind.layers.insert(layer.into(), kind.model.clone());
        }
        let mut mob = Mob::new(
            1,
            std::sync::Arc::new(kind),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        mob.age = 37;
        let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
        // Iron's one equipment layer, as the game resolves it for each slot that wears it.
        let iron = [("entity/equipment/humanoid/iron".to_owned(), None)];
        let draw = |mob: &Mob| {
            let worn = WornArmor {
                armor: std::array::from_fn(|i| {
                    mob.extra
                        .slot_stack(horizon_items::equipment::ARMOR[i])
                        .map(|_| WornPiece {
                            layers: &iron[..],
                            trim: None,
                        })
                }),
                body: None,
            };
            let mut out = Vec::new();
            render_with_hidden(
                mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &worn,
                &[],
                Default::default(),
                None,
                &mut out,
            );
            out
        };
        let whole = draw(&mob).len();
        assert!(whole > 0);
        let armour = |name: &str| Some(horizon_client::items::ItemStack::new(name, 1));
        mob.extra
            .equipment
            .set(HEAD, armour("minecraft:iron_helmet"));
        mob.extra
            .equipment
            .set(FEET, armour("minecraft:iron_boots"));
        // An enchanted helmet: its layer has the glint.
        let protection = vec![("minecraft:protection".into(), 1)];
        crate::mobs::gear::set(&mut mob, crate::mobs::gear::HEAD, protection);
        let worn = draw(&mob);
        assert_eq!(worn.len(), 3 * whole, "the body, the helmet, the boots");
        let (helmet, boots) = (&worn[whole..2 * whole], &worn[2 * whole..]);
        assert!(
            helmet
                .iter()
                .all(|v| v.layer == ARMOR_GLINT && v.color == 0xFFFF_FFFF)
        );
        assert!(boots.iter().all(|v| v.layer == 0 && v.color == 0xFFFF_FFFF));
        let scoped = |shown: EquipmentRender| {
            let _scope = EquipmentScope::enter(shown);
            draw(&mob)
        };
        // The helmet hidden: the boots follow the body.
        let mut shown = EquipmentRender::new();
        shown.hide(Worn::Head, Drawn::Base);
        let hidden = scoped(shown);
        assert_eq!(hidden.len(), 2 * whole);
        assert!(hidden[whole..].iter().all(|v| v.layer == 0));
        // Its glint hidden: the helmet draws plain.
        let mut shown = EquipmentRender::new();
        shown.hide(Worn::Head, Drawn::Glint);
        let plain = scoped(shown);
        assert_eq!(plain.len(), 3 * whole);
        assert!(
            plain[whole..2 * whole]
                .iter()
                .all(|v| v.layer == 0 && v.glint_uv == [0.0, 0.0])
        );
        // The boots tinted red: their green and blue go, red and alpha stay; the rest is as it was.
        let mut shown = EquipmentRender::new();
        shown.tint(Worn::Feet, 0xFF_0000);
        let red = scoped(shown);
        assert_eq!(red.len(), 3 * whole);
        assert!(red[2 * whole..].iter().all(|v| v.color == 0xFF00_00FF));
        let colors = |v: &[Vertex]| v.iter().map(|v| v.color).collect::<Vec<_>>();
        assert_eq!(colors(&red[..2 * whole]), colors(&worn[..2 * whole]));
        // A slot it doesn't wear changes nothing, and outside the scope everything draws again.
        let mut shown = EquipmentRender::new();
        shown.hide(Worn::Chest, Drawn::Base);
        assert_eq!(scoped(shown).len(), 3 * whole);
        assert_eq!(shown_equipment(), EquipmentRender::new());
        assert_eq!(colors(&draw(&mob)), colors(&worn));
    }

    /// `EquipmentLayerRenderer.renderLayers`: the glint of an enchanted piece
    /// goes on its first layer only when it has no trim, and on the trim
    /// layer of a trimmed one; an unenchanted piece glints nowhere. The trim
    /// may live on the kept stack or only in the gear store (spawned
    /// equipment): both resolve through the same effective stack. A baby's
    /// `humanoid_baby` layers carry no trim, so its base layer glints.
    #[test]
    fn an_enchanted_trimmed_piece_glints_only_on_its_trim() {
        use horizon_items::equipment::HEAD;
        // Iron's one equipment layer, as the game resolves it.
        let iron = [("entity/equipment/humanoid/iron".to_owned(), None)];
        let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
        let draw = |enchanted: bool, stack_trim: bool, store_trim: bool, baby: bool| {
            let (mut mob, data) = humanoid_zombie();
            if baby {
                mob.extra.age = -1;
            }
            assert_eq!(mob.is_baby(), baby);
            let mut kind = (*mob.kind).clone();
            kind.layers
                .insert("zombie#helmet".into(), kind.model.clone());
            mob.kind = std::sync::Arc::new(kind);
            let mut helmet = crate::items::ItemStack::new("minecraft:iron_helmet", 1);
            if stack_trim {
                helmet.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
            }
            mob.extra.equipment.set(HEAD, Some(helmet));
            if enchanted {
                let protection = vec![("minecraft:protection".into(), 1)];
                crate::mobs::gear::set(&mut mob, crate::mobs::gear::HEAD, protection);
            }
            if store_trim {
                crate::mobs::gear::set_trim(
                    &mut mob,
                    crate::mobs::gear::HEAD,
                    Some(("minecraft:gold".into(), "minecraft:coast".into())),
                );
            }
            // As `worn_equipment_layers` resolves it: a baby's piece has
            // no trim layer, whatever the stack or store carries.
            let trimmed = (stack_trim || store_trim) && !baby;
            let worn = WornArmor {
                armor: std::array::from_fn(|i| {
                    (i == 0).then_some(WornPiece {
                        layers: &iron[..],
                        trim: trimmed.then(|| "horizon/trim/test".to_owned()),
                    })
                }),
                body: None,
            };
            let mut out = Vec::new();
            render_with_hidden(
                &mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &worn,
                &[],
                Default::default(),
                None,
                &mut out,
            );
            out
        };
        // The bare body: one draw of the helmet model per armour layer.
        let (bare_mob, bare_data) = humanoid_zombie();
        let mut bare = Vec::new();
        render_with_hidden(
            &bare_mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &bare_data,
            &Default::default(),
            &[],
            Default::default(),
            None,
            &mut bare,
        );
        let whole = bare.len();
        assert!(whole > 0);
        let glints = |v: &[Vertex]| v.iter().all(|v| v.layer == ARMOR_GLINT);
        let unglinted = |v: &[Vertex]| v.iter().all(|v| v.layer == 0);
        // Enchanted and trimmed, the trim on the stack or only in the gear
        // store: the base layer is plain, the trim glints.
        for (stack_trim, store_trim) in [(true, false), (false, true)] {
            let trimmed = draw(true, stack_trim, store_trim, false);
            assert_eq!(trimmed.len(), 3 * whole, "the body, the helmet, its trim");
            assert!(unglinted(&trimmed[whole..2 * whole]));
            assert!(glints(&trimmed[2 * whole..]));
        }
        // A baby in the same trimmed, enchanted gear: no trim layer is
        // drawn, and the base layer glints (`hasTrim` is false for
        // `humanoid_baby`).
        for (stack_trim, store_trim) in [(true, false), (false, true)] {
            let baby = draw(true, stack_trim, store_trim, true);
            assert_eq!(baby.len(), 2 * whole, "the body and the helmet");
            assert!(glints(&baby[whole..]));
        }
        // Enchanted and untrimmed: the base layer glints.
        let plain = draw(true, false, false, false);
        assert_eq!(plain.len(), 2 * whole, "the body and the helmet");
        assert!(glints(&plain[whole..]));
        // Unenchanted: neither layer glints, trimmed or not.
        let dull_trimmed = draw(false, false, true, false);
        assert_eq!(dull_trimmed.len(), 3 * whole);
        assert!(unglinted(&dull_trimmed[whole..]));
        let dull = draw(false, false, false, false);
        assert_eq!(dull.len(), 2 * whole);
        assert!(unglinted(&dull[whole..]));
    }

    #[test]
    fn creeper_swelling_uses_local_fuse_and_keeps_java_zero_division() {
        let mut mob = Mob::new(
            1,
            crate::mobs::sensor_scan_tests::kind(),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        mob.previous_swell = 19;
        mob.swell = 20;
        assert_eq!(creeper_swelling(&mob, 0.5), 19.5 / 28.0);
        mob.max_swell = 40;
        assert_eq!(creeper_swelling(&mob, 0.5), 19.5 / 38.0);
        mob.max_swell = 2;
        assert!(creeper_swelling(&mob, 0.5).is_infinite());
        mob.previous_swell = 0;
        mob.swell = 0;
        assert!(creeper_swelling(&mob, 0.5).is_nan());
    }

    #[test]
    fn offhand_does_not_inherit_mainhand_components() {
        use crate::items::ItemStack;
        let mut extra = super::super::Extra::default();
        let mut main = ItemStack::new("minecraft:crossbow", 1);
        main.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Main hand".into()));
        extra.set_main_hand_stack(Some(main));
        extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:crossbow".into()),
        );
        assert_eq!(
            held_item_stack(&extra, false)
                .unwrap()
                .custom_name()
                .as_deref(),
            Some("Main hand")
        );
        assert!(
            held_item_stack(&extra, true)
                .unwrap()
                .custom_name()
                .is_none()
        );
        // An admiring piglin holds gold beside its crossbow. Both the item
        // id and the model components must come from the appropriate hand.
        extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:gold_ingot".into()),
        );
        assert_eq!(
            &*held_item_stack(&extra, true).unwrap().item,
            "minecraft:gold_ingot"
        );
        assert_eq!(
            &*held_item_stack(&extra, false).unwrap().item,
            "minecraft:crossbow"
        );
        extra.set_slot_id(horizon_items::equipment::OFFHAND, None);
        assert!(held_item_stack(&extra, true).is_none());
    }

    /// The elytra's flight yaw (`AvatarRenderer.extractFlightData`) lerps
    /// the velocity of the previous tick towards this tick's, so the model
    /// does not step once per tick while the view turns (#4104).
    #[test]
    fn the_elytra_flight_yaw_lerps_the_velocity_between_ticks() {
        use crate::mobs::{Anim, Brain, Flags, MobType, Part};
        use horizon_core::geometry::Vec3;
        use serde_json::json;
        use std::sync::Arc;

        let model = Arc::new(Part::parse("root", &json!({"children": {"head": {}}})));
        let kind = Arc::new(MobType {
            shadow: None,
            id: "minecraft:player".into(),
            species: Species::Zombie,
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
            category: "misc".into(),
            max_health: 20.0,
            speed: 0.1,
            flying_speed: 0.02,
            attack_damage: 1.0,
            attack_knockback: 0.0,
            follow_range: 0.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Arc::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            always_baby: false,
            experience_multiplier: 1.0,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Flags::default(),
            model,
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Camel,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        });
        let gliding = |previous: Vec3, current: Vec3| {
            let mut m = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
            m.extra.fall_flying = true;
            m.extra.fall_fly_ticks = 20;
            m.extra.previous_velocity = previous;
            m.velocity = current;
            m
        };
        let from = Vec3::new(0.4, 0.0, 0.4);
        let to = Vec3::new(0.0, 0.0, 0.5);
        let at = |m: &Mob, alpha: f32| base_transform_at(m, alpha, glam::Mat4::IDENTITY);
        let differs = |a: glam::Mat4, b: glam::Mat4| {
            a.to_cols_array()
                .iter()
                .zip(b.to_cols_array())
                .any(|(x, y)| (x - y).abs() > 1.0e-4)
        };
        let m = gliding(from, to);
        // The ends are the two ticks' velocities.
        assert!(!differs(at(&m, 0.0), at(&gliding(from, from), 0.0)));
        assert!(!differs(at(&m, 1.0), at(&gliding(to, to), 1.0)));
        // Between them the yaw is that of the lerped velocity, which is
        // neither end: the current tick's alone made it snap.
        let mid = Vec3::new(0.2, 0.0, 0.45);
        let half = at(&m, 0.5);
        assert!(!differs(half, at(&gliding(mid, mid), 0.5)));
        assert!(differs(half, at(&gliding(to, to), 0.5)));
        assert!(differs(half, at(&gliding(from, from), 0.5)));
    }

    /// Six faces whose corners span `min` to `max`.
    fn cube(min: [f32; 3], max: [f32; 3]) -> Vec<super::super::Polygon> {
        let corner = |p: [f32; 3]| [p[0], p[1], p[2], 0.0, 0.0];
        (0..6)
            .map(|_| super::super::Polygon {
                normal: [0.0; 3],
                vertices: [corner(min), corner(max), corner(min), corner(max)],
                cull_back: false,
            })
            .collect()
    }

    /// `StuckInBodyLayer.submit`: the copies drawn are the old loop's first
    /// ones, in its random order, and no more than `MAX_STUCK_DRAWN` however
    /// large the count a server sends.
    #[test]
    fn stuck_arrows_draw_the_first_copies_up_to_a_bound() {
        use horizon_core::random::{LegacyRandom, RandomSource};
        // Cubes per part of `BODY_PARTS`; the legs' second cube is a test's.
        let cubes = |part: usize| [1, 1, 1, 1, 2, 2][part];
        // The draws as the loop over the whole count made them.
        let unbounded = |id: i32, count: i32, on_surface: bool| {
            let mut random = LegacyRandom::new(i64::from(id));
            let mut out = Vec::new();
            for _ in 0..count {
                let part = random.next_int_bound(6).unwrap() as usize;
                let cube = random.next_int_bound(cubes(part) as i32).unwrap() as usize;
                let mut mid = [
                    random.next_float(),
                    random.next_float(),
                    random.next_float(),
                ];
                if on_surface {
                    let plane = random.next_int_bound(3).unwrap() as usize;
                    mid[plane] = snap_to_face(mid[plane]);
                }
                out.push(StuckPlacement { part, cube, mid });
            }
            out
        };
        for (id, on_surface) in [(7, false), (7, true), (-123_456, false)] {
            for count in [0, 1, 5, 40, MAX_STUCK_DRAWN] {
                let drawn: Vec<_> = stuck_placements(id, count, on_surface, cubes).collect();
                assert_eq!(drawn, unbounded(id, count, on_surface), "{id} {count}");
            }
            let at_most = unbounded(id, MAX_STUCK_DRAWN, on_surface);
            for count in [MAX_STUCK_DRAWN + 1, i32::MAX] {
                let drawn: Vec<_> = stuck_placements(id, count, on_surface, cubes).collect();
                assert_eq!(drawn, at_most, "{id} {count}");
            }
        }
        // A part with no cube ends the copies there.
        let headless = stuck_placements(7, 40, false, |part| usize::from(part != 0)).count();
        let first_head = unbounded(7, 40, false).iter().position(|s| s.part == 0);
        assert_eq!(Some(headless), first_head);
    }

    /// `ModelPart.cubes`: the corners of each cube of a part, six faces apiece.
    #[test]
    fn cube_bounds_follow_the_faces_of_each_cube() {
        let mut polygons = cube([-4.0, -8.0, -2.0], [4.0, 0.0, 2.0]);
        polygons.extend(cube([0.0, 0.0, 0.0], [1.0, 2.0, 3.0]));
        let part = Part {
            name: "body".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons,
            children: Vec::new(),
        };
        assert_eq!(
            cube_bounds(&part),
            vec![
                [-4.0, -8.0, -2.0, 4.0, 0.0, 2.0],
                [0.0, 0.0, 0.0, 1.0, 2.0, 3.0]
            ]
        );
    }

    /// `StuckInBodyLayer.snapToFace`.
    #[test]
    fn a_stuck_item_snaps_to_the_far_or_the_middle_face() {
        assert_eq!(snap_to_face(0.75), 1.0);
        assert_eq!(snap_to_face(0.5), 0.5);
        assert_eq!(snap_to_face(0.1), 0.5);
    }

    /// What sticks in a split limb or body on the side of its joint that turns, half way down
    /// the cube, rides that half (`stuck_in_body`), so it follows a bent forearm, shin or chest;
    /// on the other side, or in a part that does not split, it stays on the part it was drawn for.
    #[test]
    fn a_stuck_item_past_the_joint_rides_the_half_that_turns() {
        let arm = [-3.0, -2.0, -2.0, 1.0, 10.0, 2.0];
        assert_eq!(stuck_part("right_arm", arm, 3.0), "right_arm");
        assert_eq!(stuck_part("right_arm", arm, 5.0), "right_forearm");
        let leg = [-2.0, 0.0, -2.0, 2.0, 12.0, 2.0];
        assert_eq!(stuck_part("left_leg", leg, 11.0), "left_shin");
        assert_eq!(stuck_part("left_leg", leg, 1.0), "left_leg");
        // The body turns its upper half: what sticks in the chest bows with it.
        let body = [-4.0, 0.0, -2.0, 4.0, 12.0, 2.0];
        assert_eq!(stuck_part("body", body, 3.0), "chest");
        assert_eq!(stuck_part("body", body, 9.0), "body");
        assert_eq!(
            stuck_part("head", [-4.0, -8.0, -4.0, 4.0, 0.0, 4.0], -1.0),
            "head"
        );
    }

    /// `ModPose::root` moves the model by its offset in pixels, and turns and scales it about the
    /// middle of the body, 0.75 blocks above the feet (at y = 0 of this frame, the body's middle
    /// at y = -0.75).
    #[test]
    fn a_mod_root_moves_in_pixels_and_turns_and_scales_about_the_middle() {
        let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let at = |r: [f32; 9], p: [f32; 3]| mod_root(r).transform_point3(glam::Vec3::from(p));
        let near = |got: glam::Vec3, want: [f32; 3]| {
            assert!(
                got.abs_diff_eq(glam::Vec3::from(want), 1e-5),
                "{got} != {want:?}"
            );
        };
        // At rest nothing moves.
        assert!(mod_root(rest).abs_diff_eq(glam::Mat4::IDENTITY, 1e-6));
        // 16 pixels along x: a block.
        let mut moved = rest;
        moved[0] = 16.0;
        near(at(moved, [0.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        near(at(moved, [0.5, -1.0, 2.0]), [1.5, -1.0, 2.0]);
        // A quarter turn about z: the middle stays, the feet, 0.75 below it along +y of this
        // frame, swing out to -x.
        let mut turned = rest;
        turned[5] = std::f32::consts::FRAC_PI_2;
        near(at(turned, [0.0, -0.75, 0.0]), [0.0, -0.75, 0.0]);
        near(at(turned, [0.0, 0.0, 0.0]), [-0.75, -0.75, 0.0]);
        near(at(turned, [0.0, -1.75, 0.0]), [1.0, -0.75, 0.0]);
        // Scaled per axis about the middle.
        let mut scaled = rest;
        scaled[6..9].copy_from_slice(&[2.0, 3.0, 4.0]);
        near(at(scaled, [0.0, -0.75, 0.0]), [0.0, -0.75, 0.0]);
        near(at(scaled, [1.0, 0.0, 1.0]), [2.0, 1.5, 4.0]);
        // Turned, then moved: the offset is not turned with the model.
        let mut both = turned;
        both[0] = 16.0;
        near(at(both, [0.0, 0.0, 0.0]), [0.25, -0.75, 0.0]);
    }

    /// A bent forearm (`set_player_pose`) turns the held item about the arm's joint; on an arm
    /// scaled to nothing there is no joint to turn about (the arm's matrix has no inverse) and
    /// the hand keeps the arm's own matrix, finite, instead of NaN.
    #[test]
    fn a_bent_forearm_on_an_arm_scaled_to_nothing_keeps_the_hand_finite() {
        let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let part = |name: &str, pose: [f32; 9], children: Vec<Part>| Part {
            name: name.to_owned(),
            pose,
            polygons: Vec::new(),
            children,
        };
        let arm = [-5.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let forearm = part("right_forearm", rest, Vec::new());
        let model = part("root", rest, vec![part("right_arm", arm, vec![forearm])]);
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:player".into();
        let mob = Mob::new(
            1,
            std::sync::Arc::new(kind),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        let hand = |poses: &Poses| {
            hand_base(&mob, &model, glam::Mat4::IDENTITY, poses, &[], false, None).unwrap()
        };
        let mut poses = Poses::new(&model);
        let straight = hand(&poses);
        // The elbow bent: the forearm leaves its rest pose.
        *poses.get("right_forearm") = [0.0, 4.0, 0.0, -1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let bent = hand(&poses);
        assert!(bent.is_finite());
        assert!(
            !bent.abs_diff_eq(straight, 1e-4),
            "the item turns with the forearm"
        );
        poses.get("right_arm")[6] = 0.0;
        let flat = hand(&poses);
        assert!(flat.is_finite(), "{flat}");
        *poses.get("right_forearm") = rest;
        assert_eq!(flat, hand(&poses), "the item stays where the arm has it");
    }

    #[test]
    fn legacy_crouch_moves_the_shoulder_parrot_to_minus_one_point_five_blocks() {
        let legacy = anim::legacy_crouch_attachment_y_for(true);
        assert_eq!(legacy, -3.2);
        assert_eq!(shoulder_parrot_y(true, legacy), -1.5);
        assert_eq!(shoulder_parrot_y(true, 0.0), -1.3);
        assert_eq!(shoulder_parrot_y(false, legacy), -1.5);
    }

    #[test]
    fn shoulder_parrot_textures_follow_the_variant() {
        assert_eq!(shoulder_parrot_texture(0), "entity/parrot/parrot_red_blue");
        assert_eq!(shoulder_parrot_texture(4), "entity/parrot/parrot_grey");
        // Parrot.Variant.byId clamps an id out of range.
        assert_eq!(shoulder_parrot_texture(5), "entity/parrot/parrot_grey");
        assert_eq!(shoulder_parrot_texture(-1), "entity/parrot/parrot_red_blue");
    }

    /// VillagerProfessionLayer's textures (type, or baby for a baby;
    /// profession; level) of every villager and zombie villager are in the
    /// prepared resources: a missing one draws nothing.
    #[test]
    fn villager_layers_name_textures_that_exist() {
        let Some((root, types)) = super::test_models() else {
            return;
        };
        for kind in ["minecraft:villager", "minecraft:zombie_villager"] {
            let kind = std::sync::Arc::new(types.types[kind].clone());
            for baby in [false, true] {
                for t in 0..VILLAGER_TYPES.len() {
                    for p in 0..crate::mobs::villager::profession_table().entries().len() {
                        let mut m =
                            Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
                        m.extra.age = if baby { -24000 } else { 0 };
                        (m.extra.variant, m.extra.villager_level) = (t as u8, 5);
                        m.extra.profession =
                            super::super::villager::ProfessionState::from_index(p as u8);
                        let layers = layers(&m, m.age as f32, &Default::default());
                        let group = if baby { "/baby/" } else { "/type/" };
                        assert!(
                            layers.iter().any(|l| l.texture.contains(group)),
                            "{kind:?} baby={baby}: no {group} layer"
                        );
                        for layer in layers {
                            let png = root
                                .join(format!("assets/minecraft/textures/{}.png", layer.texture));
                            assert!(png.is_file(), "missing {}", png.display());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sulfur_cube_opaque_core_is_submitted_before_its_translucent_shell() {
        let Some((_, mut types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types.remove("minecraft:sulfur_cube").unwrap());
        let data = empty_mob_data();
        let atlas = |name: &str| {
            Some(if name.contains("_inner") {
                [0.0, 0.0, 0.25, 0.25]
            } else {
                [0.5, 0.5, 0.75, 0.75]
            })
        };
        for baby in [false, true] {
            let mut mob = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
            mob.extra.age = if baby { -24000 } else { 0 };
            super::super::sulfur_cube::finalize(&mut mob);
            assert_eq!(mob.is_baby(), baby);
            for posed in [false, true] {
                let mut vertices = Vec::new();
                if posed {
                    render_posed(
                        &mob,
                        0.5,
                        glam::Mat4::IDENTITY,
                        &atlas,
                        0xf0f0,
                        &data,
                        &Default::default(),
                        &mut vertices,
                    );
                } else {
                    render(
                        &mob,
                        0.5,
                        glam::DVec3::ZERO,
                        &atlas,
                        0xf0f0,
                        &data,
                        &mut vertices,
                    );
                }
                assert_eq!(
                    vertices.len(),
                    48,
                    "both real six-face models must be drawn"
                );
                assert!(
                    vertices[..24].iter().all(|v| v.uv[0] <= 0.25),
                    "opaque core must precede shell"
                );
                assert!(vertices[24..].iter().all(|v| v.uv[0] >= 0.5));
            }
            mob.extra.set_body(Some("minecraft:stone".into()));
            let mut vertices = Vec::new();
            render(
                &mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &mut vertices,
            );
            assert_eq!(
                vertices.len(),
                24,
                "a swallowed block still hides the default core"
            );
            assert!(vertices.iter().all(|v| v.uv[0] >= 0.5));
        }
    }
    /// CopperGolemRenderer: the emissive eye layer draws the eye texture on
    /// the body's model, every polygon of it, at each oxidation level. The
    /// prepared `copper_golem#eyes` model has no polygons, so the eyes
    /// showed the body texture's black sockets.
    #[test]
    fn copper_golem_eyes_are_drawn_on_the_body_model() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types["minecraft:copper_golem"].clone());
        let data = empty_mob_data();
        let atlas = |name: &str| {
            Some(if name.contains("copper_golem_eyes") {
                [0.5, 0.5, 0.75, 0.75]
            } else {
                [0.0, 0.0, 0.25, 0.25]
            })
        };
        for variant in 0..4 {
            let mut mob = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
            mob.extra.variant = variant;
            let mut vertices = Vec::new();
            render(
                &mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &mut vertices,
            );
            let body = vertices.iter().filter(|v| v.uv[0] <= 0.25).count();
            let eyes = vertices.iter().filter(|v| v.uv[0] >= 0.5).count();
            assert!(body > 0, "variant {variant}: no body drawn");
            assert_eq!(
                eyes, body,
                "variant {variant}: the eye layer covers the body"
            );
        }
    }
    /// `VexModel.translateToHand`: the held item is drawn at 0.55 scale and
    /// moved by the vex's own offset, so the vex's sword is the tiny one
    /// vanilla shows. It was drawn at the full size, like a zombie's.
    #[test]
    fn the_vex_holds_its_item_at_the_small_scale() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types["minecraft:vex"].clone());
        let mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        let data = empty_mob_data();
        for left in [false, true] {
            let t = held_item_transform(&mob, 0.5, glam::DVec3::ZERO, &data, left).unwrap();
            // The model's own part scale is 1, so the item's scale is the
            // renderer's: `poseStack.scale(0.55F, 0.55F, 0.55F)`.
            for axis in [t.x_axis, t.y_axis, t.z_axis] {
                let scale = axis.truncate().length();
                assert!(
                    (scale - 0.55).abs() < 1.0e-5,
                    "the vex's item is drawn at 0.55 scale, got {scale}"
                );
            }
        }
    }

    /// `CrossedArmsItemLayer`: a villager and a wandering trader show their
    /// main hand's item over the folded arms, and nothing in the off hand.
    #[test]
    fn villagers_and_traders_hold_items_in_crossed_arms() {
        let Some((root, types)) = super::test_models() else {
            return;
        };
        let assets = crate::assets::Assets::load(&root).unwrap();
        let facts = crate::blocks::BlockFacts::load(&root, &assets.registry).unwrap();
        let data = MobData::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
            &facts,
        );
        for id in ["minecraft:villager", "minecraft:wandering_trader"] {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
            let main = mob.main_arm_left();
            assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, main).is_none());
            mob.extra.set_main_hand(Some("minecraft:emerald".into()));
            assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, main).is_some());
            assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, !main).is_none());
        }
    }

    #[test]
    fn held_transforms_match_the_standalone_layer_for_both_arms() {
        let (mut mob, data) = humanoid_zombie();
        let camera = glam::DVec3::new(0.25, 1.625, -3.75);
        let mut models = super::super::skin::SkinModels::default();
        let mut frame = crate::gfx::entity_skin::SkinFrame::default();
        let packs = packs(&data);
        mob.extra.set_main_hand(Some("minecraft:iron_sword".into()));
        mob.anim.attack_anim = 0.6;
        mob.body_yaw = 42.0;
        for (species, anim) in [
            (Species::Zombie, super::super::Anim::Zombie),
            (Species::Frostbite, super::super::Anim::Zombie),
            (Species::WitherSkeleton, super::super::Anim::Skeleton),
            (Species::Piglin, super::super::Anim::Piglin),
        ] {
            let kind = std::sync::Arc::make_mut(&mut mob.kind);
            kind.species = species;
            kind.anim = anim;
            for left_main in [true, false] {
                mob.extra.left_handed = left_main;
                for both in [false, true] {
                    mob.extra.set_slot_id(
                        horizon_items::equipment::OFFHAND,
                        both.then(|| "minecraft:torch".into()),
                    );
                    let mut hands = HeldTransforms::default();
                    let mut skin = super::super::skin::Skin::new(&mut models, &mut frame);
                    render_skinned_with_packs(
                        &mob,
                        0.375,
                        camera,
                        &|_| Some([0.0, 0.0, 1.0, 1.0]),
                        0xf0f0,
                        &data,
                        &packs,
                        &Default::default(),
                        Default::default(),
                        None,
                        &mut Vec::new(),
                        &mut skin,
                        Some(&mut hands),
                    );
                    for left in [false, true] {
                        let expected = (both || left == left_main).then(|| {
                            held_item_transform(&mob, 0.375, camera, &data, left).unwrap()
                        });
                        assert_eq!(
                            hands.get(left).map(|t| t.to_cols_array().map(f32::to_bits)),
                            expected.map(|t| t.to_cols_array().map(f32::to_bits))
                        );
                    }
                }
            }
        }
    }

    /// Mobs without an `ItemInHandLayer` in vanilla (endermen, iron golems,
    /// snow golems, wardens, creakings) never draw a held item (#20924).
    #[test]
    fn mobs_without_item_in_hand_layer_never_draw_held_items() {
        let (mut mob, data) = humanoid_zombie();
        mob.extra.set_slot_id(
            horizon_items::equipment::MAINHAND,
            Some("minecraft:diamond_sword".into()),
        );
        mob.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:shield".into()),
        );
        // Humanoids with ItemInHandLayer draw held items.
        assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, false).is_some());
        assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, true).is_some());

        for species in [
            Species::Enderman,
            Species::IronGolem,
            Species::SnowGolem,
            Species::Warden,
            Species::Creaking,
        ] {
            let mut kind = (*mob.kind).clone();
            kind.species = species;
            mob.kind = std::sync::Arc::new(kind);
            assert!(
                held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, false).is_none(),
                "{species:?} main hand has no ItemInHandLayer"
            );
            assert!(
                held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, true).is_none(),
                "{species:?} off hand has no ItemInHandLayer"
            );
        }
    }
    /// `FrostbiteRenderer` adds a `FrostbiteOuterLayer`: the body's model a
    /// quarter pixel larger (`ModelLayers.FROSTBITE_OUTER_LAYER`) under
    /// `frostbite_outer_layer.png`, for an adult only (`if (!state.isBaby)`)
    /// and not for an invisible one (`coloredCutoutModelCopyLayerRender`).
    /// `ModelLayers` registers no shell for a baby.
    #[test]
    fn an_adult_frostbite_draws_its_frost_shell_a_baby_or_an_invisible_one_none() {
        let (mut mob, _) = humanoid_zombie();
        let mut kind = (*mob.kind).clone();
        kind.species = Species::Frostbite;
        mob.kind = std::sync::Arc::new(kind);
        let shell = |m: &Mob| {
            layers(m, 0.0, &Default::default())
                .into_iter()
                .find(|l| l.model == "frostbite#outer")
        };
        let layer = shell(&mob).expect("an adult frostbite draws its frost shell");
        assert_eq!(layer.texture, "entity/zombie/frostbite_outer_layer");
        assert_eq!(layer.color, 0xFFFF_FFFF);
        assert!(!layer.full_bright);
        mob.extra.age = -1;
        assert!(mob.is_baby(), "a negative age makes a frostbite a baby");
        assert!(shell(&mob).is_none(), "a baby frostbite draws no shell");
        mob.extra.age = 0;
        mob.invisible = true;
        assert!(
            shell(&mob).is_none(),
            "an invisible frostbite's shell is not drawn"
        );
    }

    /// `MobTypes::load` reads every layer whose name shares the type's model
    /// prefix, so the shell the layer list names is one the renderer can draw.
    #[test]
    fn the_frostbite_type_loads_its_shell_model() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let frostbite = &types.types["minecraft:frostbite"];
        assert!(
            frostbite.layer("frostbite#main").is_some(),
            "the body model"
        );
        assert!(
            frostbite.layer("frostbite#outer").is_some(),
            "the frost shell model, `ModelLayers.FROSTBITE_OUTER_LAYER`"
        );
    }

    /// PhantomRenderer.scale moves the model down into its 0.5-high box:
    /// the model's origin ends 1.501 - 1.3125 blocks above the feet (times
    /// the size's scale), not 1.501 like other mobs (#3008).
    #[test]
    fn the_phantom_model_sits_in_its_box() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types["minecraft:phantom"].clone());
        let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        for (size, scale) in [(0, 1.0f32), (5, 1.75)] {
            mob.extra.size = size;
            let origin =
                base_transform(&mob, 1.0, glam::DVec3::ZERO).transform_point3(glam::Vec3::ZERO);
            let y = (1.501 - 1.3125) * scale;
            assert!(
                (origin.y - y).abs() < 1.0e-4,
                "size {size}: origin {origin}"
            );
            assert!(
                (origin.z.abs() - 0.1875 * scale).abs() < 1.0e-4,
                "size {size}: origin {origin}"
            );
        }
    }
    /// `EquipmentLayerRenderer.renderLayers`: the extra armour layers (a
    /// player's) take their own overlay, `NO_OVERLAY` or the armour glint,
    /// never the hurt tint of the body, and the glint samples the model UV.
    #[test]
    fn extra_armour_layers_carry_their_glint_not_the_hurt_tint() {
        // The batch gives these overlays their own materials (13, the water
        // mask, draws depth only): the glint must not be one of them.
        use crate::gfx::{
            ENERGY_SWIRL_OVERLAY, SHADOW_OVERLAY, TEXT_POLYGON_OFFSET_OVERLAY,
            TRANSLUCENT_GLINT_ITEM_OVERLAY, TRANSLUCENT_ITEM_OVERLAY, TRANSLUCENT_PARTICLE_OVERLAY,
            WATER_MASK_OVERLAY,
        };
        assert!(
            ![
                WATER_MASK_OVERLAY,
                SHADOW_OVERLAY,
                TRANSLUCENT_PARTICLE_OVERLAY,
                TRANSLUCENT_ITEM_OVERLAY,
                TRANSLUCENT_GLINT_ITEM_OVERLAY,
                ENERGY_SWIRL_OVERLAY,
                TEXT_POLYGON_OFFSET_OVERLAY,
            ]
            .contains(&ARMOR_GLINT)
        );
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
        let mut mob = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
        mob.hurt_time = 5;
        let data = empty_mob_data();
        let atlas = |_: &str| Some([0.0, 0.0, 0.25, 0.25]);
        let part = &kind.model;
        for overlay in [ARMOR_GLINT, 0] {
            let mut vertices = Vec::new();
            render_with(
                &mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &Default::default(),
                &[(part, [0.5, 0.5, 0.75, 0.75], 0xFFFF_FFFF, overlay, false)],
                &mut vertices,
            );
            let (armour, body): (Vec<&Vertex>, Vec<&Vertex>) =
                vertices.iter().partition(|v| v.uv[0] >= 0.5);
            assert!(!armour.is_empty() && !body.is_empty());
            // The hurt body keeps its red overlay.
            let hurt = body_overlay(&mob, 0.5);
            assert_ne!(hurt, 0);
            assert!(body.iter().all(|v| v.layer == hurt));
            assert!(armour.iter().all(|v| v.layer == overlay));
            // The glint scrolls the layer's model UV (0..1 over the texture).
            for v in &armour {
                if overlay == ARMOR_GLINT {
                    assert!((v.glint_uv[0] - (v.uv[0] - 0.5) * 4.0).abs() < 1e-4);
                    assert!((v.glint_uv[1] - (v.uv[1] - 0.5) * 4.0).abs() < 1e-4);
                } else {
                    // The source rect's tag for the resource-pack model pass.
                    assert_eq!(v.glint_uv, [0.5, -0.5]);
                }
            }
        }
    }
    #[test]
    fn a_dyed_leather_armour_keeps_its_colour() {
        // EquipmentLayerRenderer.getColorForLayer: a dyeable layer takes
        // the stack's dye colour, the colour it has when undyed otherwise.
        let mut stack = crate::items::ItemStack::new("minecraft:leather_helmet", 1);
        // Undyed leather: the colour the leather layer has when undyed.
        assert_eq!(armor_tint(Some(0xA06540), Some(&stack)), abgr(0xA06540));
        // Dyed: the stack's own colour.
        stack.data_mut().dyed_color = Some(0x0000FF);
        assert_eq!(armor_tint(Some(0xA06540), Some(&stack)), abgr(0x0000FF));
        // A layer that is not dyeable is not tinted.
        assert_eq!(armor_tint(None, Some(&stack)), 0xFFFF_FFFF);
    }

    /// `ColorLerper.getLerpedColor(Type.SHEEP, ageInTicks)`: the points the
    /// 26.3 jar gave — 0, half a step, one whole step, a step boundary, the
    /// last step back into white, and the 400-tick (16-step) wrap.
    #[test]
    fn jeb_wool_lerps_through_the_sixteen_dye_colours() {
        assert_eq!(jeb_wool_rgb(0.0), 0xE6E6E6);
        assert_eq!(jeb_wool_rgb(12.5), 0xD0A37D);
        assert_eq!(jeb_wool_rgb(25.0), 0xBA6015);
        assert_eq!(jeb_wool_rgb(25.0), sheep_wool_rgb(1));
        assert_eq!(jeb_wool_rgb(50.0), 0x953A8D);
        assert_eq!(jeb_wool_rgb(399.0), 0xDDDDDD);
        assert_eq!(jeb_wool_rgb(400.0), 0xE6E6E6);
    }

    fn sheep_layer(m: &Mob, model: &str, age: f32) -> Option<Layer> {
        layers(m, age, &Default::default())
            .into_iter()
            .find(|l| l.model == model)
    }

    /// SheepRenderer.extractRenderState's `jeb_` magic name: the wool layer
    /// takes the lerped colour and cycles with the age, a white `jeb_` sheep
    /// keeps its undercoat (SheepWoolUndercoatLayer draws for it too), and
    /// the dye colour, the baby model and the shears still win.
    #[test]
    fn a_jeb_sheep_cycles_its_wool_colour_and_keeps_the_undercoat() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types["minecraft:sheep"].clone());
        let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        mob.custom_name = Some("jeb_".into());
        let young = sheep_layer(&mob, "sheep#wool", 0.0)
            .expect("an unsheared sheep draws its wool")
            .color;
        assert_eq!(young, abgr(0xE6E6E6));
        let older = sheep_layer(&mob, "sheep#wool", 100.0)
            .expect("an unsheared sheep draws its wool")
            .color;
        assert_ne!(young, older, "the colour cycles with the age");
        let undercoat = sheep_layer(&mob, "sheep#wool_undercoat", 0.0)
            .expect("a jeb_ sheep keeps its undercoat");
        assert_eq!(undercoat.color, abgr(0xE6E6E6));
        // A name that is not exactly "jeb_" leaves a dyed sheep's colour, and
        // a non-white sheep has its undercoat too.
        mob.custom_name = Some("jeb".into());
        mob.extra.color = 14;
        let dyed = abgr(sheep_wool_rgb(14));
        assert_eq!(
            sheep_layer(&mob, "sheep#wool", 0.0)
                .expect("an unsheared sheep draws its wool")
                .color,
            dyed
        );
        assert_eq!(
            sheep_layer(&mob, "sheep#wool_undercoat", 0.0)
                .expect("a dyed sheep keeps its undercoat")
                .color,
            dyed
        );
        // A baby `jeb_` sheep gets the lerped colour on the baby wool and
        // never an undercoat.
        mob.custom_name = Some("jeb_".into());
        mob.extra.color = 0;
        mob.extra.age = -24000;
        assert!(mob.is_baby());
        assert_eq!(
            sheep_layer(&mob, "sheep_baby#wool", 50.0)
                .expect("a baby sheep draws its wool")
                .color,
            abgr(0x953A8D)
        );
        assert!(sheep_layer(&mob, "sheep#wool_undercoat", 50.0).is_none());
        // Sheared: no wool layer at all.
        mob.extra.age = 0;
        mob.extra.sheared = true;
        assert!(sheep_layer(&mob, "sheep#wool", 0.0).is_none());
    }
}

#[cfg(test)]
mod scroll_tests {
    #[test]
    fn a_pufferfish_bobs_by_eight_hundredths() {
        // PufferfishRenderer.setupRotations: cos(ageInTicks * 0.05) * 0.08.
        assert!((super::pufferfish_bob_y(0.0) - 0.08).abs() < 1e-6);
        let quarter = std::f32::consts::FRAC_PI_2 / 0.05;
        assert!(super::pufferfish_bob_y(quarter).abs() < 1e-3);
        assert!(super::pufferfish_bob_y(2.0 * quarter) < -0.0799);
    }

    use super::*;

    #[test]
    fn the_scrolling_texture_wraps_around() {
        // RenderTypes.breezeWind: the breeze's wind layer's texture scrolls
        // by 0.02 of the texture per tick, the wind charge's by 0.03.
        assert_eq!(scroll_offset(0.0, BREEZE_WIND_SCROLL), 0.0);
        assert!((scroll_offset(25.0, BREEZE_WIND_SCROLL) - 0.5).abs() < 1e-6);
        assert!((scroll_offset(50.0, BREEZE_WIND_SCROLL) - 0.0).abs() < 1e-6);
        assert!((scroll_offset(50.0, WIND_CHARGE_SCROLL) - 0.5).abs() < 1e-6);
        assert!((scroll_offset(100.0, WIND_CHARGE_SCROLL) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn the_scrolled_u_wraps_inside_the_texture() {
        // Without a scroll the U is the vertex's own.
        assert_eq!(scroll_u(0.25, 0.0), 0.25);
        assert_eq!(scroll_u(1.0, 0.0), 1.0);
        // With one, it moves and wraps around the texture.
        assert!((scroll_u(0.25, 0.5) - 0.75).abs() < 1e-6);
        assert!((scroll_u(0.75, 0.5) - 0.25).abs() < 1e-6);
        assert!((scroll_u(1.0, 0.5) - 0.5).abs() < 1e-6);
    }

    /// `SheepWoolLayer.submit` returns early on a sheared sheep, but
    /// `SheepWoolUndercoatLayer.submit` has no isSheared guard: a sheared
    /// dyed sheep keeps its undercoat and loses only its wool.
    #[test]
    fn a_sheared_dyed_sheep_keeps_its_wool_undercoat() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kind = std::sync::Arc::new(types.types["minecraft:sheep"].clone());
        let sheep = |color: u8, sheared: bool, baby: bool| {
            let mut m = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
            m.extra.color = color;
            m.extra.sheared = sheared;
            m.extra.age = if baby { -24000 } else { 0 };
            m
        };
        // The sheep's wool layers, model, texture and colour, in submission order.
        let wool = |m: &Mob| -> Vec<(String, String, u32)> {
            layers(m, 0.0, &Default::default())
                .into_iter()
                .filter(|l| l.model.contains("#wool"))
                .map(|l| (l.model.into_owned(), l.texture.into_owned(), l.color))
                .collect()
        };
        let dyed = abgr(sheep_wool_rgb(1));
        let layer = |model: &str, texture: &str| (model.to_owned(), texture.to_owned(), dyed);

        // The regression: the pre-fix single `!sheared` guard skipped both
        // layers, so a sheared dyed sheep drew nothing. It must keep the
        // undercoat alone, in its own colour and texture.
        assert_eq!(
            wool(&sheep(1, true, false)),
            [layer(
                "sheep#wool_undercoat",
                "entity/sheep/sheep_wool_undercoat"
            )]
        );
        // Guards, already green before the fix: a sheared white sheep has no
        // undercoat to keep, a baby has no undercoat at all, and an unsheared
        // dyed sheep draws both layers as before.
        assert!(wool(&sheep(0, true, false)).is_empty());
        assert_eq!(
            wool(&sheep(1, false, true)),
            [layer("sheep_baby#wool", "entity/sheep/sheep_wool_baby")]
        );
        assert!(wool(&sheep(1, true, true)).is_empty());
        assert_eq!(
            wool(&sheep(1, false, false)),
            [
                layer("sheep#wool_undercoat", "entity/sheep/sheep_wool_undercoat"),
                layer("sheep#wool", "entity/sheep/sheep_wool")
            ]
        );
    }

    /// `anim::Poses` keys parts by a hash of their name: within any vanilla model, two
    /// different names never share one (they would share a pose).
    #[test]
    fn no_two_part_names_share_a_key() {
        let Some((_, types)) = super::test_models() else {
            return;
        };
        fn names<'a>(p: &'a Part, out: &mut Vec<&'a str>) {
            out.push(&p.name);
            for c in &p.children {
                names(c, out);
            }
        }
        let mut models = 0;
        for kind in types.types.values() {
            for model in std::iter::once(&kind.model).chain(kind.layers.values()) {
                let mut all = Vec::new();
                names(model, &mut all);
                let mut keys = std::collections::HashMap::new();
                for name in all {
                    let other = *keys.entry(super::super::anim::key(name)).or_insert(name);
                    assert_eq!(other, name, "{} shares a key", kind.id);
                }
                models += 1;
            }
        }
        assert!(models > 100);
    }

    /// The CPU cost of posing a mob farm (tools/stress_scenes.py `stress_mobs`): 1000 mobs of
    /// 8 kinds through `render_with`, as `mob_geometry` draws them each frame. Prints the median
    /// thread CPU time per frame (busy machines stretch wall time), the vertices and a hash of them (the same hash before and after a speed-up
    /// means the same picture). `cargo test --profile fast -p horizon-client --lib
    /// benchmark_mob_farm_geometry -- --ignored --nocapture`.
    #[test]
    #[ignore = "manual benchmark; needs the prepared resources"]
    fn benchmark_mob_farm_geometry() {
        use std::{hash::Hasher, hint::black_box, time::Instant};
        let Some((_, types)) = super::test_models() else {
            return;
        };
        let kinds = [
            "husk", "creeper", "cow", "pig", "sheep", "chicken", "villager", "spider",
        ]
        .map(|k| std::sync::Arc::new(types.types[&format!("minecraft:{k}")].clone()));
        let mobs: Vec<Mob> = (0..1000u32)
            .map(|i| {
                let (layer, row, col) = (i / 200, i / 20 % 10, i % 20);
                let at = horizon_core::geometry::Vec3::new(
                    -14.25 + 1.5 * f64::from(col),
                    1.0 + 2.5 * f64::from(layer),
                    8.0 + 2.0 * f64::from(row),
                );
                let mut m = Mob::new(i + 1, kinds[i as usize % 8].clone(), at, 180.0);
                m.previous = at;
                m.age = i;
                m
            })
            .collect();
        let data = empty_mob_data();
        let atlas = |name: &str| {
            let h = name.len() as f32 / 64.0;
            Some([h, h, h + 0.25, h + 0.25])
        };
        let camera = glam::DVec3::new(0.5, 9.6, 0.5);
        let mut out = Vec::new();
        let frame = |out: &mut Vec<Vertex>| {
            out.clear();
            for m in &mobs {
                render_with(
                    m,
                    0.5,
                    camera,
                    &atlas,
                    0xf0f0,
                    &data,
                    &Default::default(),
                    &[],
                    out,
                );
            }
        };
        frame(&mut out);
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        hash.write(bytemuck::cast_slice(&out));
        // The thread's own CPU time where the platform gives it, else wall time.
        let timed = |f: &mut dyn FnMut()| {
            let (wall, cpu) = (Instant::now(), horizon_client_render::spans::thread_cpu());
            f();
            match (horizon_client_render::spans::thread_cpu(), cpu) {
                (Some(end), Some(start)) => (end - start).as_secs_f64() * 1000.0,
                _ => wall.elapsed().as_secs_f64() * 1000.0,
            }
        };
        let mut times = Vec::new();
        for _ in 0..30 {
            times.push(timed(&mut || frame(black_box(&mut out))));
        }
        times.sort_by(f64::total_cmp);
        println!(
            "mob farm: 1000 mobs, {} vertices, {:.3} ms/frame (median of 30, min {:.3}), hash {:016x}",
            out.len(),
            times[15],
            times[0],
            hash.finish()
        );
        // Where it goes: the body's poses alone (state, pose map, setupAnim), then the
        // body's vertices alone from those poses.
        let median = |mut f: Box<dyn FnMut() + '_>| {
            let mut t: Vec<f64> = (0..30).map(|_| timed(&mut f)).collect();
            t.sort_by(f64::total_cmp);
            t[15]
        };
        let posed: Vec<(std::sync::Arc<Part>, Poses)> = mobs
            .iter()
            .map(|m| {
                let model = m.kind.model.clone();
                let mut poses = Poses::new(&model);
                anim::setup(m, &anim::state(m, 0.5), &mut poses, &data.animations);
                (model, poses)
            })
            .collect();
        let poses_ms = median(Box::new(|| {
            for m in &mobs {
                let model = m.kind.model.clone();
                let mut poses = Poses::new(&model);
                anim::setup(m, &anim::state(m, 0.5), &mut poses, &data.animations);
                black_box(&poses);
            }
        }));
        let mut body = Vec::new();
        let draw_ms = median(Box::new(|| {
            body.clear();
            for (m, (model, poses)) in mobs.iter().zip(&posed) {
                let base = base_transform(m, 0.5, camera);
                draw(
                    model,
                    base,
                    poses,
                    [0.0, 0.0, 0.25, 0.25],
                    u32::MAX,
                    0xf0f0,
                    0,
                    &mut body,
                );
            }
            black_box(&body);
        }));
        println!(
            "  body poses only {poses_ms:.3} ms; body vertices only {draw_ms:.3} ms ({} vertices)",
            body.len()
        );
    }
}

/// A silverfish (drawn with its type's texture) whose model is one quad.
#[cfg(test)]
fn silverfish() -> Mob {
    use crate::mobs::Polygon;
    use std::sync::Arc;

    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.species = Species::Silverfish;
    k.texture = "entity/silverfish".into();
    k.model = Arc::new(Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![Polygon {
            normal: [0.0, 0.0, -1.0],
            cull_back: false,
            vertices: [
                [0.0, 0.0, 0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0, 1.0, 1.0],
                [0.0, 1.0, 0.0, 0.0, 1.0],
            ],
        }],
        children: Vec::new(),
    });
    Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0)
}

#[cfg(test)]
mod emissive_tests {
    use super::*;
    use horizon_optifine::{blink::Blinks, emissive::Emissive, random_textures::RandomTextures};
    use std::sync::{Arc, RwLock};

    fn data(files: &[&str]) -> MobData {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "horizon-render-emissive-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            // Rules files pick variant 2; images are only their names.
            let text = if file.ends_with(".properties") {
                "textures.1=2"
            } else {
                ""
            };
            std::fs::write(path, text).unwrap();
        }
        let random = RandomTextures::scan(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
        );
        let blinks = Blinks::scan(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
            &random,
        );
        let mut emissive = Emissive::scan(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
            &random,
        );
        emissive.pair_beside(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
            blinks.files(),
        );
        let _ = std::fs::remove_dir_all(&root);
        MobData {
            random_textures: RwLock::new(random),
            emissive: RwLock::new(Arc::new(emissive)),
            blinks: RwLock::new(blinks),
            ..empty_mob_data()
        }
    }

    /// Every sprite the test atlas has, each at its own rect.
    fn atlas(name: &str) -> Option<[f32; 4]> {
        match name {
            "entity/silverfish" => Some([0.0, 0.0, 0.5, 0.5]),
            "entity/silverfish_e" => Some([0.5, 0.5, 1.0, 1.0]),
            "entity/silverfish_blink" => Some([0.0, 0.5, 0.5, 1.0]),
            _ => None,
        }
    }

    #[test]
    fn an_emissive_overlay_draws_the_body_again_at_full_brightness() {
        let lit = (3 * 16) | ((5 * 16) << 8);
        let m = silverfish();
        let draw = |data: &MobData| {
            let mut out = Vec::new();
            render_with(
                &m,
                0.0,
                glam::DVec3::ZERO,
                &atlas,
                lit,
                data,
                &Default::default(),
                &[],
                &mut out,
            );
            out
        };
        // No `_e` file: one quad, as vanilla.
        let plain = draw(&data(&["assets/minecraft/textures/entity/silverfish.png"]));
        assert_eq!(plain.len(), 4);
        assert!(plain.iter().all(|v| v.light == lit));
        let glowing = draw(&data(&[
            "assets/minecraft/textures/entity/silverfish.png",
            "assets/minecraft/textures/entity/silverfish_e.png",
        ]));
        assert_eq!(glowing.len(), 8);
        let (body, glow) = glowing.split_at(4);
        assert!(body.iter().all(|v| v.light == lit));
        assert!(glow.iter().all(|v| v.light == FULL_BRIGHT));
        // The overlay samples its own sprite, and keeps the body's shading normals.
        assert!(glow.iter().all(|v| v.uv[0] >= 0.5 && v.uv[1] >= 0.5));
        assert!(body.iter().all(|v| v.uv[0] <= 0.5 && v.uv[1] <= 0.5));
        assert_eq!(
            glow.iter().map(|v| v.normal).collect::<Vec<_>>(),
            body.iter().map(|v| v.normal).collect::<Vec<_>>()
        );
    }

    #[test]
    fn retained_avatars_exclude_only_skins_with_sprite_variants() {
        let data = data(&[
            "assets/minecraft/textures/entity/player/wide/steve.png",
            "assets/minecraft/textures/entity/player/wide/steve_blink.png",
            "assets/minecraft/optifine/random/entity/player/slim/alex.properties",
            "assets/minecraft/optifine/random/entity/player/slim/alex2.png",
        ]);
        let packs = packs(&data);
        assert!(packs.has_sprite_variants("entity/player/wide/steve"));
        assert!(packs.has_sprite_variants("entity/player/slim/alex"));
        assert!(!packs.has_sprite_variants("entity/player/wide/kai"));
    }

    #[test]
    fn a_blink_frame_replaces_the_texture_for_a_few_ticks() {
        let data = data(&[
            "assets/minecraft/textures/entity/silverfish.png",
            "assets/minecraft/textures/entity/silverfish_blink.png",
        ]);
        let uvs = |age: u32| {
            let mut m = silverfish();
            m.age = age;
            let mut out = Vec::new();
            render_with(
                &m,
                0.0,
                glam::DVec3::ZERO,
                &atlas,
                0,
                &data,
                &Default::default(),
                &[],
                &mut out,
            );
            out.iter().map(|v| v.uv).collect::<Vec<_>>()
        };
        // Entity 1's phase is 0x9E3779B1 % 150 = 61: of every 150 ticks, it blinks for the
        // default 5 from age 89 (89 + 61 = 150).
        let shut = |uv: &Vec<[f32; 2]>| uv.iter().all(|uv| uv[0] <= 0.5 && uv[1] >= 0.5);
        let open = |uv: &Vec<[f32; 2]>| uv.iter().all(|uv| uv[0] <= 0.5 && uv[1] <= 0.5);
        assert!(open(&uvs(88)));
        assert!(shut(&uvs(89)));
        assert!(shut(&uvs(93)));
        assert!(open(&uvs(94)));
        assert!(shut(&uvs(89 + 150)));
    }

    #[test]
    fn a_blink_shows_its_own_glow_or_none() {
        let atlas = |name: &str| {
            let u = match name {
                "entity/silverfish" => 0.0,
                "entity/silverfish_e" => 0.25,
                "entity/silverfish_blink" => 0.5,
                "entity/silverfish_blink_e" => 0.75,
                _ => return None,
            };
            Some([u, 0.0, u + 0.25, 1.0])
        };
        let base = [
            "assets/minecraft/textures/entity/silverfish.png",
            "assets/minecraft/textures/entity/silverfish_e.png",
            "assets/minecraft/textures/entity/silverfish_blink.png",
        ];
        let at = |data: &MobData, age: u32| {
            let mut m = silverfish();
            m.age = age;
            drawn(&m, data, &atlas)
        };
        // Age 89 is shut (see above), 0 open.
        let plain = data(&base);
        let open = at(&plain, 0);
        assert_eq!(open.len(), 8);
        assert!(inside(&open[4..], 0.25), "the texture's glow");
        let shut = at(&plain, 89);
        assert_eq!(shut.len(), 4, "no glowing open eyes over the shut ones");
        assert!(inside(&shut, 0.5));
        let mut own = base.to_vec();
        own.push("assets/minecraft/textures/entity/silverfish_blink_e.png");
        let shut = at(&data(&own), 89);
        assert_eq!(shut.len(), 8);
        assert!(inside(&shut[4..], 0.75), "the frame's own glow");
    }

    /// Draws `m` and returns each vertex's (uv, light).
    fn drawn(m: &Mob, data: &MobData, atlas: Atlas) -> Vec<([f32; 2], u32)> {
        let mut out = Vec::new();
        render_with(
            m,
            0.0,
            glam::DVec3::ZERO,
            atlas,
            7,
            data,
            &Default::default(),
            &[],
            &mut out,
        );
        out.iter().map(|v| (v.uv, v.light)).collect()
    }

    /// Whether every vertex samples inside the rect starting at `at` (each rect is 0.25 wide).
    fn inside(vertices: &[([f32; 2], u32)], at: f32) -> bool {
        vertices
            .iter()
            .all(|(uv, _)| (at..=at + 0.25).contains(&uv[0]))
    }

    #[test]
    fn a_layer_glows_with_its_own_overlay() {
        let mut m = silverfish();
        let k = Arc::make_mut(&mut m.kind);
        k.species = Species::Sheep;
        k.layers.insert("sheep#wool".into(), k.model.clone());
        let data = data(&[
            "assets/minecraft/textures/entity/sheep/sheep.png",
            "assets/minecraft/textures/entity/sheep/sheep_wool.png",
            "assets/minecraft/textures/entity/sheep/sheep_wool_e.png",
        ]);
        let atlas = |name: &str| {
            let u = match name {
                "entity/sheep/sheep" => 0.0,
                "entity/sheep/sheep_wool" => 0.25,
                "entity/sheep/sheep_wool_e" => 0.5,
                _ => return None,
            };
            Some([u, 0.0, u + 0.25, 1.0])
        };
        let v = drawn(&m, &data, &atlas);
        assert_eq!(v.len(), 12, "body, wool, wool's glow");
        assert!(inside(&v[..4], 0.0) && inside(&v[4..8], 0.25) && inside(&v[8..], 0.5));
        assert!(v[..8].iter().all(|(_, light)| *light == 7));
        assert!(v[8..].iter().all(|(_, light)| *light == FULL_BRIGHT));
    }

    #[test]
    fn a_random_variant_glows_with_its_own_overlay_only() {
        const RANDOM: &str = "assets/minecraft/optifine/random/entity";
        let atlas = |name: &str| {
            let u = match name {
                "entity/silverfish" => 0.0,
                "entity/silverfish_e" => 0.25,
                "minecraft:optifine/random/entity/silverfish2" => 0.5,
                "minecraft:optifine/random/entity/silverfish2_e" => 0.75,
                _ => return None,
            };
            Some([u, 0.0, u + 0.25, 1.0])
        };
        let seen = || crate::mobs::random_textures::Seen {
            biome: None,
            y: 64,
            blocks: Vec::new(),
            moon_phase: 0,
            day_time: 0,
            weather: horizon_optifine::random::Weather::Clear,
        };
        let props = format!("{RANDOM}/silverfish.properties");
        let variant = format!("{RANDOM}/silverfish2.png");
        let variant_e = format!("{RANDOM}/silverfish2_e.png");
        let base = [
            "assets/minecraft/textures/entity/silverfish.png",
            "assets/minecraft/textures/entity/silverfish_e.png",
        ];
        for own_overlay in [true, false] {
            let mut files = vec![base[0], base[1], props.as_str(), variant.as_str()];
            if own_overlay {
                files.push(variant_e.as_str());
            }
            let data = data(&files);
            let mut m = silverfish();
            {
                let textures = data.random_textures.read().unwrap();
                crate::mobs::random_textures::choose(
                    &mut m,
                    &textures,
                    &data,
                    &Default::default(),
                    Some(seen()),
                    0,
                    &|_| None,
                );
            }
            let v = drawn(&m, &data, &atlas);
            assert!(inside(&v[..4], 0.5), "the variant");
            if own_overlay {
                assert_eq!(v.len(), 8);
                assert!(inside(&v[4..], 0.75), "its own overlay, not silverfish_e");
            } else {
                assert_eq!(v.len(), 4, "silverfish_e doesn't glow over silverfish2");
            }
        }
    }

    #[test]
    fn worn_armour_glows_when_its_extra_layer_says_so() {
        let m = silverfish();
        let data = data(&[]);
        let atlas = |_: &str| Some([0.0, 0.0, 0.5, 0.5]);
        let part = m.kind.model.clone();
        let extra = [
            (part.as_ref(), [0.5, 0.0, 1.0, 0.5], 0xFFFF_FFFF, 0, false),
            (part.as_ref(), [0.5, 0.5, 1.0, 1.0], 0xFFFF_FFFF, 0, true),
        ];
        let mut out = Vec::new();
        render_with(
            &m,
            0.0,
            glam::DVec3::ZERO,
            &atlas,
            7,
            &data,
            &Default::default(),
            &extra,
            &mut out,
        );
        assert_eq!(out.len(), 12, "body, armour, armour's glow");
        assert!(out[..8].iter().all(|v| v.light == 7));
        assert!(out[8..].iter().all(|v| v.light == FULL_BRIGHT));
    }

    /// A pack's `fox_item` anchor stands in for `FoxHeldItemLayer`'s head translate and head
    /// turns (EMF's `Mixin_Fox_BlockOffset`): the item sits at the anchor, then the mouth
    /// offset and the upright turn, wherever the head part is.
    #[test]
    fn a_fox_item_anchor_replaces_the_head_and_keeps_the_mouth_offset() {
        use glam::{Mat4, Vec3};
        let mut m = silverfish();
        let k = Arc::make_mut(&mut m.kind);
        k.species = Species::Fox;
        k.id = "minecraft:fox".into();
        let part = |name: &str| Part {
            name: name.into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        };
        let mut tree = part("root");
        tree.children = vec![part("body"), part("head")];
        k.layers.insert("fox#main".into(), Arc::new(tree));
        let root = std::env::temp_dir().join(format!("horizon-fox-item-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cem_dir = root.join("assets/minecraft/optifine/cem");
        std::fs::create_dir_all(&cem_dir).unwrap();
        // The head far from the anchor, every part held still over whatever vanilla posed,
        // and the anchor 2, 3 and 4 px from the body's origin (read back as the baked layer
        // holds it: parsing the file's frame is not what this tests).
        std::fs::write(
            cem_dir.join("fox.jem"),
            r#"{"models": [{"part": "body", "id": "mouth_bone", "attach": true,
                "attachments": {"fox_item": [2, 3, 4]},
                "animations": [{
                    "body.tx": "0", "body.ty": "0", "body.tz": "0",
                    "body.rx": "0", "body.ry": "0", "body.rz": "0",
                    "root.tx": "0", "root.ty": "0", "root.tz": "0",
                    "root.rx": "0", "root.ry": "0", "root.rz": "0",
                    "head.tx": "5", "head.ty": "16.5", "head.tz": "-3",
                    "mouth_bone.tx": "0", "mouth_bone.ty": "0", "mouth_bone.tz": "0"
                }]}]}"#,
        )
        .unwrap();
        let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
        let types = [("minecraft:fox".into(), m.kind.clone())].into();
        let cem = crate::mobs::cem::CemModels::load(&source, &types);
        std::fs::remove_dir_all(&root).unwrap();
        let data = data(&[]);
        *data.cem.write().unwrap() = Arc::new(cem);
        let anchors = data
            .cem
            .read()
            .unwrap()
            .layer("fox#main")
            .unwrap()
            .anchors
            .clone();
        let [x, y, z] = anchors
            .iter()
            .find(|(_, kind, _)| kind == "fox_item")
            .expect("the file's fox_item anchor")
            .2;

        let t = held_item_transform(&m, 1.0, glam::DVec3::ZERO, &data, false).unwrap();
        let expected = base_transform(&m, 1.0, glam::DVec3::ZERO)
            * Mat4::from_translation(Vec3::new(x, y, z) / 16.0)
            * Mat4::from_translation(Vec3::new(0.06, 0.27, -0.5))
            * Mat4::from_rotation_x(90.0f32.to_radians());
        assert!(
            t.abs_diff_eq(expected, 1.0e-5),
            "the item at the anchor and the mouth offset, not the head: {t} vs {expected}"
        );
    }

    #[test]
    fn charged_creeper_energy_swirl_uses_selected_cem_model_variant() {
        let mut m = silverfish();
        let k = Arc::make_mut(&mut m.kind);
        k.species = Species::Creeper;
        k.id = "minecraft:creeper".into();
        k.texture = "entity/creeper/creeper".into();
        k.layers.insert(
            "creeper#armor".into(),
            Arc::new(Part {
                name: "root".into(),
                pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: Vec::new(),
                children: vec![Part {
                    name: "head".into(),
                    pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    polygons: Vec::new(),
                    children: Vec::new(),
                }],
            }),
        );
        m.extra.charged = true;

        let root = std::env::temp_dir().join(format!("horizon-swirl-cem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cem_dir = root.join("assets/minecraft/optifine/cem");
        std::fs::create_dir_all(&cem_dir).unwrap();
        std::fs::write(cem_dir.join("creeper_charge.jem"), r#"{"models": []}"#).unwrap();
        std::fs::write(cem_dir.join("creeper_charge.properties"), "models.1=2\n").unwrap();
        std::fs::write(
            cem_dir.join("creeper_charge2.jem"),
            r#"{
                "texture": "creeper_charge2.png",
                "models": [{
                    "part": "head",
                    "boxes": [
                        {"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]},
                        {"coordinates": [2, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}
                    ],
                    "animations": [{"this.tx": "16"}]
                }]
            }"#,
        )
        .unwrap();
        std::fs::write(cem_dir.join("creeper_charge2.png"), b"").unwrap();

        let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
        let types = [("minecraft:creeper".into(), m.kind.clone())].into();
        let cem = crate::mobs::cem::CemModels::load(&source, &types);
        std::fs::remove_dir_all(&root).unwrap();

        let mob_data = data(&[]);
        *mob_data.cem.write().unwrap() = Arc::new(cem);
        let seen = crate::mobs::random_textures::Seen {
            biome: None,
            y: 64,
            blocks: Vec::new(),
            moon_phase: 0,
            day_time: 0,
            weather: horizon_optifine::random::Weather::Clear,
        };
        {
            let textures = mob_data.random_textures.read().unwrap();
            crate::mobs::random_textures::choose(
                &mut m,
                &textures,
                &mob_data,
                &Default::default(),
                Some(seen),
                0,
                &|_| None,
            );
        }

        assert!(
            drawn_textures(&m, &mob_data, &Default::default())
                .contains(&"minecraft:optifine/cem/creeper_charge2".to_owned())
        );

        let atlas = |name: &str| match name {
            "entity/creeper/creeper" => Some([0.0, 0.0, 0.5, 0.5]),
            "entity/creeper/creeper_armor" => Some([0.0, 0.5, 0.5, 1.0]),
            "minecraft:optifine/cem/creeper_charge2" => Some([0.5, 0.5, 1.0, 1.0]),
            _ => None,
        };
        let mut out = Vec::new();
        render_with(
            &m,
            0.0,
            glam::DVec3::ZERO,
            &atlas,
            0,
            &mob_data,
            &Default::default(),
            &[],
            &mut out,
        );
        let swirl: Vec<&Vertex> = out
            .iter()
            .filter(|v| v.layer == crate::gfx::ENERGY_SWIRL_OVERLAY)
            .collect();
        assert_eq!(swirl.len(), 48);
        assert!(swirl.iter().all(|v| {
            v.light == crate::breaking::stage_light([0.5, 0.5])
                && v.color == crate::breaking::stage_light([0.5, 0.5])
                && v.pos[0].abs() > 0.5
        }));
    }
}

#[cfg(test)]
mod random_texture_tests {
    use super::*;
    use horizon_core::geometry::Vec3;
    use horizon_optifine::random_textures::RandomTextures;
    use std::sync::RwLock;

    /// A pack whose silverfish has a second variant, every silverfish wearing it.
    fn data() -> MobData {
        let root =
            std::env::temp_dir().join(format!("horizon-render-random-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("assets/minecraft/optifine/random/entity");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("silverfish.properties"), "textures.1=2").unwrap();
        std::fs::write(dir.join("silverfish2.png"), "").unwrap();
        let random = RandomTextures::scan(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
        );
        let _ = std::fs::remove_dir_all(&root);
        MobData {
            random_textures: RwLock::new(random),
            ..empty_mob_data()
        }
    }

    fn uvs(m: &Mob, data: &MobData, atlas: Atlas) -> Vec<[f32; 2]> {
        let mut out = Vec::new();
        render_with(
            m,
            0.0,
            glam::DVec3::ZERO,
            atlas,
            0,
            data,
            &Default::default(),
            &[],
            &mut out,
        );
        out.iter().map(|v| v.uv).collect()
    }

    #[test]
    fn a_mob_draws_its_variant_and_the_texture_when_the_atlas_lacks_it() {
        let data = data();
        let mut m = silverfish();
        {
            let textures = data.random_textures.read().unwrap();
            let seen = crate::mobs::random_textures::Seen {
                biome: None,
                y: 64,
                blocks: Vec::new(),
                moon_phase: 0,
                day_time: 0,
                weather: horizon_optifine::random::Weather::Clear,
            };
            crate::mobs::random_textures::choose(
                &mut m,
                &textures,
                &data,
                &Default::default(),
                Some(seen),
                0,
                &|_| None,
            );
        }
        let both = |name: &str| match name {
            "entity/silverfish" => Some([0.0, 0.0, 0.5, 0.5]),
            "minecraft:optifine/random/entity/silverfish2" => Some([0.5, 0.5, 1.0, 1.0]),
            _ => None,
        };
        let drawn = uvs(&m, &data, &both);
        assert_eq!(drawn.len(), 4);
        assert!(drawn.iter().all(|uv| uv[0] >= 0.5 && uv[1] >= 0.5));
        let vanilla_only =
            |name: &str| (name == "entity/silverfish").then_some([0.0, 0.0, 0.5, 0.5]);
        let drawn = uvs(&m, &data, &vanilla_only);
        assert_eq!(drawn.len(), 4, "still drawn");
        assert!(drawn.iter().all(|uv| uv[0] <= 0.5 && uv[1] <= 0.5));
    }

    /// `EndermanRenderer.getRenderOffset` moves a creepy enderman by
    /// `0.02 * state.scale` blocks sideways: at `minecraft:scale` 2 the same
    /// gaussian offset doubles, and at the default it is the old 0.02.
    #[test]
    fn a_scaled_creepy_endermans_render_offset_scales() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:enderman".into();
        kind.species = Species::Enderman;
        let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        // Enderman.isCreepy: the angry flag that adds the offset.
        m.extra.flag = true;
        m.extra.model_scale = 1.0;
        let one = m.render_pose(0.5).origin(glam::DVec3::ZERO);
        assert!(one.length() > 0.0, "the offset is the renderer's gaussian");
        m.extra.model_scale = 2.0;
        let two = m.render_pose(0.5).origin(glam::DVec3::ZERO);
        assert!((two.x - 2.0 * one.x).abs() < 1.0e-12, "{two:?} vs {one:?}");
        assert!((two.z - 2.0 * one.z).abs() < 1.0e-12, "{two:?} vs {one:?}");
        assert_eq!(two.y, 0.0);
    }

    /// `LivingEntityRenderer.submit` translates a sleeper toward its pillow
    /// before `poseStack.scale(state.scale)`: the bed offset is not scaled and
    /// the pose after it is. The uniform scale after `setupRotations` instead
    /// would leave the pose's own translations unscaled; the one before the
    /// sleeping translation would scale the bed.
    #[test]
    fn a_scaled_sleepers_bed_offset_is_not_scaled() {
        use crate::mobs::Species;
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:villager".into();
        kind.species = Species::Villager;
        (kind.width, kind.height, kind.eye_height) = (0.6, 1.95, 1.62);
        let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        // Villager.sleeping: the bed faces north, so the head goes to +z.
        m.extra.ints[1] = 1;
        // The eye height of the standing pose, as `submit` extracts it.
        let bed = |m: &Mob| {
            let eye = m.awake_dims().2 as f32;
            glam::Vec3::new(0.0, 0.0, eye - 0.1)
        };
        let unscaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
        let unscaled_pose = glam::Mat4::from_translation(-bed(&m)) * unscaled;
        m.extra.model_scale = 2.0;
        let scaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
        let scaled_pose = glam::Mat4::from_translation(-bed(&m)) * scaled;
        let expected = glam::Mat4::from_scale(glam::Vec3::splat(2.0)) * unscaled_pose;
        let got = scaled_pose.to_cols_array();
        let want = expected.to_cols_array();
        for i in 0..16 {
            assert!(
                (got[i] - want[i]).abs() < 1.0e-4,
                "element {i}: {} != {}\nscaled: {got:?}\nunscaled x2: {want:?}",
                got[i],
                want[i]
            );
        }
    }

    /// A sleeping avatar's bed offset is `getEyeHeight(Pose.STANDING) - 0.1`,
    /// and the standing eye height carries `minecraft:scale`: at scale 2 the
    /// bed offset is 3.14, not the type's 1.52, and the pose after it doubles.
    #[test]
    fn a_scaled_sleeping_avatar_uses_its_scaled_eye_height() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:player".into();
        (kind.width, kind.height, kind.eye_height) = (0.6, 1.8, 1.62);
        let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        m.extra.avatar_pose = crate::pose::Pose::Sleeping;
        m.extra.ints[1] = 1;
        let bed = |m: &Mob| {
            let eye = m.kind.eye_height as f32 * m.model_scale();
            glam::Vec3::new(0.0, 0.0, eye - 0.1)
        };
        let unscaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
        let unscaled_pose = glam::Mat4::from_translation(-bed(&m)) * unscaled;
        m.extra.model_scale = 2.0;
        let scaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
        let scaled_pose = glam::Mat4::from_translation(-bed(&m)) * scaled;
        let expected = glam::Mat4::from_scale(glam::Vec3::splat(2.0)) * unscaled_pose;
        let got = scaled_pose.to_cols_array();
        let want = expected.to_cols_array();
        for i in 0..16 {
            assert!(
                (got[i] - want[i]).abs() < 1.0e-4,
                "element {i}: {} != {}\nscaled: {got:?}\nunscaled x2: {want:?}",
                got[i],
                want[i]
            );
        }
    }

    /// The avatar's 0.9375 `AvatarRenderer.scale` and the entity's own
    /// `minecraft:scale` are two factors: at scale 2 the model is 1.875 times
    /// the model's, not 3.75, so the submitted scale is not applied twice.
    #[test]
    fn an_avatar_at_scale_two_scales_its_model_once() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:player".into();
        let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        m.extra.model_scale = 2.0;
        let transform = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
        for axis in [glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z] {
            let length = transform.transform_vector3(axis).length();
            assert!(
                (length - 1.875).abs() < 1.0e-5,
                "{axis:?} scales by {length}, not 2 * 0.9375"
            );
        }
    }
}

#[cfg(test)]
mod texture_table_tests {
    use super::{VILLAGER_TYPES, body, layers};
    use crate::mobs::{Mob, Part, Species};
    use std::sync::Arc;

    fn mob_of_species(species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0)
    }

    /// #21100: a server's pack variant draws with the textures and model its
    /// synchronized entry names (`WolfRenderer`, `PigRenderer`, `CowRenderer`,
    /// `ZombieNautilusRenderer`), as a vanilla client draws it.
    #[test]
    fn a_synced_pack_variant_draws_its_entrys_textures_and_model() {
        use horizon_core::json_nbt::json_to_tag;
        use serde_json::json;
        // The looks are process-global: keep a configuration finishing (which
        // reinstalls them) out of this test's assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let mut registries = horizon_protocol::registry::Dynamic::default();
        let mut sync = |registry: &str, name: &str, data: serde_json::Value| {
            registries
                .registries
                .entry(format!("minecraft:{registry}"))
                .or_default()
                .push((name.to_owned(), Some(json_to_tag(&data).unwrap())));
        };
        let wolf = |stem: &str| {
            json!({"wild": format!("looks:entity/wolf/{stem}"),
                "tame": format!("looks:entity/wolf/{stem}_tame"),
                "angry": format!("looks:entity/wolf/{stem}_angry")})
        };
        sync(
            "wolf_variant",
            "looks:ghost",
            json!({"assets": wolf("ghost"), "baby_assets": wolf("ghost_baby")}),
        );
        sync(
            "pig_variant",
            "looks:frost",
            json!({"asset_id": "looks:entity/pig/frost",
                "baby_asset_id": "looks:entity/pig/frost_baby", "model": "cold"}),
        );
        sync(
            "cow_variant",
            "looks:sand",
            json!({"asset_id": "minecraft:entity/cow/sand",
                "baby_asset_id": "minecraft:entity/cow/sand_baby", "model": "warm"}),
        );
        sync(
            "zombie_nautilus_variant",
            "looks:reef",
            json!({"asset_id": "looks:entity/nautilus/reef", "model": "warm"}),
        );
        sync(
            "cat_variant",
            "looks:void",
            json!({"asset_id": "looks:entity/cat/void",
                "baby_asset_id": "looks:entity/cat/void_baby"}),
        );
        sync(
            "chicken_variant",
            "looks:plump",
            json!({"asset_id": "looks:entity/chicken/plump",
                "baby_asset_id": "looks:entity/chicken/plump_baby", "model": "cold"}),
        );
        sync(
            "frog_variant",
            "looks:pond",
            json!({"asset_id": "looks:entity/frog/pond"}),
        );
        // The game's own pale wolf and black cat, synced like any entry: they
        // are the names an out-of-range index used to resolve to.
        sync(
            "wolf_variant",
            "minecraft:pale",
            json!({"assets": wolf("pale_synced"), "baby_assets": wolf("pale_synced_baby")}),
        );
        sync(
            "cat_variant",
            "minecraft:black",
            json!({"asset_id": "looks:entity/cat/black_synced",
                "baby_asset_id": "looks:entity/cat/black_synced_baby"}),
        );
        crate::mobs::pack_variants::install_synced_looks(&registries);
        let of = |species, name| {
            let mut m = mob_of_species(species);
            m.extra.variant = crate::mobs::finalize::add_variant(species, name);
            m
        };
        let mut wolf = of(Species::Wolf, "looks:ghost");
        assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost");
        wolf.extra.anger = 1;
        assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost_angry");
        wolf.extra.tame = true;
        assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost_tame");
        wolf.extra.age = -24_000;
        assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost_baby_tame");
        let mut pig = of(Species::Pig, "looks:frost");
        assert_eq!(
            body(&pig),
            ("cold_pig#main".into(), "looks:entity/pig/frost".into())
        );
        pig.extra.age = -24_000;
        assert_eq!(
            body(&pig),
            ("pig_baby#main".into(), "looks:entity/pig/frost_baby".into())
        );
        let mut cow = of(Species::Cow, "looks:sand");
        assert_eq!(
            body(&cow),
            ("warm_cow#main".into(), "entity/cow/sand".into())
        );
        cow.extra.age = -24_000;
        assert_eq!(
            body(&cow),
            ("warm_cow_baby#main".into(), "entity/cow/sand_baby".into())
        );
        let mut cat = of(Species::Cat, "looks:void");
        assert_eq!(body(&cat).1, "looks:entity/cat/void");
        cat.extra.age = -24_000;
        assert_eq!(body(&cat).1, "looks:entity/cat/void_baby");
        let reef = of(Species::ZombieNautilus, "looks:reef");
        assert_eq!(
            body(&reef),
            (
                "zombie_nautilus_coral#main".into(),
                "looks:entity/nautilus/reef".into()
            )
        );
        let mut chicken = of(Species::Chicken, "looks:plump");
        assert_eq!(
            body(&chicken),
            (
                "cold_chicken#main".into(),
                "looks:entity/chicken/plump".into()
            )
        );
        chicken.extra.age = -24_000;
        assert_eq!(
            body(&chicken),
            (
                "chicken_baby#main".into(),
                "looks:entity/chicken/plump_baby".into()
            )
        );
        let frog = of(Species::Frog, "looks:pond");
        assert_eq!(
            body(&frog),
            ("frog#main".into(), "looks:entity/frog/pond".into())
        );
        // A builtin index draws its synced entry, but an out-of-range index
        // names no entry: it must fall back to the tables' clamp (striped,
        // all_black), not draw the pale wolf / black cat a default name
        // would resolve to now that those entries are synced.
        let pale = of(Species::Wolf, "minecraft:pale");
        assert_eq!(body(&pale).1, "looks:entity/wolf/pale_synced");
        let mut stray_wolf = mob_of_species(Species::Wolf);
        stray_wolf.extra.variant = 255;
        assert_eq!(body(&stray_wolf).1, "entity/wolf/wolf_striped");
        let black = of(Species::Cat, "minecraft:black");
        assert_eq!(body(&black).1, "looks:entity/cat/black_synced");
        let mut stray_cat = mob_of_species(Species::Cat);
        stray_cat.extra.variant = 255;
        assert_eq!(body(&stray_cat).1, "entity/cat/cat_all_black");
        // Leave no synced looks behind for tests that draw the built-in
        // tables without taking the guard.
        crate::mobs::pack_variants::install_synced_looks(
            &horizon_protocol::registry::Dynamic::default(),
        );
        // A new configuration's looks replace the drawn ones at once: the pale
        // wolf is vanilla's own again (`wolf_variant/pale`'s wild asset).
        assert_eq!(body(&pale).1, "entity/wolf/wolf");
    }

    #[test]
    fn rabbit_texture_table_matches_every_variant_toast_and_age() {
        let mut m = mob_of_species(Species::Rabbit);
        for variant in [0u8, 1, 2, 3, 4, 5, 6, 99, 255] {
            m.extra.variant = variant;
            let name = match variant {
                1 => "white",
                2 => "black",
                3 => "white_splotched",
                4 => "gold",
                5 => "salt",
                99 => "caerbannog",
                _ => "brown",
            };
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(m.is_baby(), baby);
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/rabbit/rabbit_{name}{suffix}");
                assert_eq!(
                    body(&m).1.as_ref(),
                    expected.as_str(),
                    "rabbit variant={variant} baby={baby}"
                );
            }
        }
        m.custom_name = Some("Toast".into());
        for variant in [0u8, 1, 99] {
            m.extra.variant = variant;
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/rabbit/rabbit_toast{suffix}");
                assert_eq!(
                    body(&m).1.as_ref(),
                    expected.as_str(),
                    "toast rabbit variant={variant} baby={baby}"
                );
            }
        }
    }

    #[test]
    fn fox_texture_table_matches_every_variant_sleep_and_age() {
        let mut m = mob_of_species(Species::Fox);
        for variant in [0u8, 1, 2, 255] {
            m.extra.variant = variant;
            let snow = if variant == 0 { "" } else { "_snow" };
            for sleeping in [false, true] {
                m.extra.ints[0] = if sleeping {
                    crate::mobs::fox::SLEEPING
                } else {
                    0
                };
                let sleep = if sleeping { "_sleep" } else { "" };
                for baby in [false, true] {
                    m.extra.age = if baby { -24_000 } else { 0 };
                    assert_eq!(m.is_baby(), baby);
                    let suffix = if baby { "_baby" } else { "" };
                    let expected = format!("entity/fox/fox{snow}{sleep}{suffix}");
                    assert_eq!(
                        body(&m).1.as_ref(),
                        expected.as_str(),
                        "fox variant={variant} sleeping={sleeping} baby={baby}"
                    );
                }
            }
        }
    }

    #[test]
    fn pig_cow_and_chicken_texture_tables_match_every_variant_and_age() {
        for (species, stem) in [
            (Species::Pig, "pig"),
            (Species::Cow, "cow"),
            (Species::Chicken, "chicken"),
        ] {
            let mut m = mob_of_species(species);
            // Past the game's own entries only 255: the indices after them are the
            // entries packs add (`pack_variants`), which draw with their own textures.
            for variant in [0u8, 1, 2, 255] {
                m.extra.variant = variant;
                let climate = match variant {
                    1 => "warm",
                    2 => "cold",
                    _ => "temperate",
                };
                for baby in [false, true] {
                    m.extra.age = if baby { -24_000 } else { 0 };
                    assert_eq!(m.is_baby(), baby);
                    let suffix = if baby { "_baby" } else { "" };
                    let expected = format!("entity/{stem}/{stem}_{climate}{suffix}");
                    assert_eq!(
                        body(&m).1.as_ref(),
                        expected.as_str(),
                        "{stem} variant={variant} baby={baby}"
                    );
                }
            }
        }
    }

    #[test]
    fn axolotl_parrot_and_frog_texture_tables_match_every_variant_and_age() {
        const AXOLOTLS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
        let mut axolotl = mob_of_species(Species::Axolotl);
        for variant in (0u8..=6).chain([255]) {
            axolotl.extra.variant = variant;
            let name = AXOLOTLS[usize::from(variant).min(AXOLOTLS.len() - 1)];
            for baby in [false, true] {
                axolotl.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(axolotl.is_baby(), baby);
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/axolotl/axolotl_{name}{suffix}");
                assert_eq!(
                    body(&axolotl).1.as_ref(),
                    expected.as_str(),
                    "axolotl variant={variant} baby={baby}"
                );
            }
        }

        const PARROTS: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "grey"];
        let mut parrot = mob_of_species(Species::Parrot);
        for variant in (0u8..=6).chain([255]) {
            parrot.extra.variant = variant;
            let name = PARROTS[usize::from(variant).min(PARROTS.len() - 1)];
            let expected = format!("entity/parrot/parrot_{name}");
            assert_eq!(
                body(&parrot).1.as_ref(),
                expected.as_str(),
                "parrot variant={variant}"
            );
        }

        let mut frog = mob_of_species(Species::Frog);
        // Past the game's own entries only 255: the indices after them are the
        // entries packs add (`pack_variants`), which draw with their own textures.
        for variant in [0u8, 1, 2, 255] {
            frog.extra.variant = variant;
            let name = match variant {
                1 => "warm",
                2 => "cold",
                _ => "temperate",
            };
            let expected = format!("entity/frog/frog_{name}");
            assert_eq!(
                body(&frog).1.as_ref(),
                expected.as_str(),
                "frog variant={variant}"
            );
        }
    }

    #[test]
    fn villager_layer_texture_tables_match_every_type_level_and_age() {
        const BIOMES: [&str; 7] = [
            "plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga",
        ];
        const LEVELS: [&str; 5] = ["stone", "iron", "gold", "emerald", "diamond"];
        assert_eq!(VILLAGER_TYPES, BIOMES);
        for (species, dir) in [
            (Species::Villager, "villager"),
            (Species::ZombieVillager, "zombie_villager"),
        ] {
            let mut m = mob_of_species(species);
            for variant in 0u8..=14 {
                m.extra.variant = variant;
                let biome = BIOMES[usize::from(variant) % BIOMES.len()];
                for baby in [false, true] {
                    m.extra.age = if baby { -24_000 } else { 0 };
                    assert_eq!(m.is_baby(), baby);
                    let sub = if baby { "baby" } else { "type" };
                    let expected = format!("entity/{dir}/{sub}/{biome}");
                    let out = layers(&m, 0.0, &Default::default());
                    assert_eq!(
                        out[0].texture.as_ref(),
                        expected.as_str(),
                        "{dir} variant={variant} baby={baby}"
                    );
                }
            }
            m.extra.age = 0;
            m.extra.variant = 2;
            m.extra.profession =
                crate::mobs::villager::ProfessionState::from_id("minecraft:librarian");
            for level in [-1i32, 0, 1, 2, 3, 4, 5, 6, 99] {
                m.extra.villager_level = level;
                let tier = LEVELS[(level.clamp(1, 5) - 1) as usize];
                let expected = format!("entity/{dir}/profession_level/{tier}");
                let out = layers(&m, 0.0, &Default::default());
                assert_eq!(out.len(), 3, "{dir} level={level}");
                assert_eq!(
                    out[2].texture.as_ref(),
                    expected.as_str(),
                    "{dir} level={level}"
                );
            }
        }
    }

    #[test]
    fn companion_mob_texture_tables_match_expected_paths() {
        const DYE_COLORS: [&str; 16] = [
            "white",
            "orange",
            "magenta",
            "light_blue",
            "yellow",
            "lime",
            "pink",
            "gray",
            "light_gray",
            "cyan",
            "purple",
            "blue",
            "brown",
            "green",
            "red",
            "black",
        ];

        // Copper golem body & eyes.
        let mut golem = mob_of_species(Species::CopperGolem);
        for (variant, suffix) in [
            (0u8, ""),
            (1, "_exposed"),
            (2, "_weathered"),
            (3, "_oxidized"),
            (4, "_oxidized"),
            (255, "_oxidized"),
        ] {
            golem.extra.variant = variant;
            let expected_body = format!("entity/copper_golem/copper_golem{suffix}");
            let expected_eyes = format!("entity/copper_golem/copper_golem_eyes{suffix}");
            assert_eq!(
                crate::mobs::copper_golem::texture(&golem),
                expected_body.as_str()
            );
            assert_eq!(
                crate::mobs::copper_golem::eye_texture(&golem),
                expected_eyes.as_str()
            );
        }

        // Equine body & markings.
        const HORSE_COLORS: [&str; 7] = [
            "white",
            "creamy",
            "chestnut",
            "brown",
            "black",
            "gray",
            "darkbrown",
        ];
        const HORSE_MARKINGS: [&str; 5] = ["", "white", "whitefield", "whitedots", "blackdots"];
        assert_eq!(crate::mobs::equine::COLORS, HORSE_COLORS);
        assert_eq!(crate::mobs::equine::MARKINGS, HORSE_MARKINGS);
        let mut horse = mob_of_species(Species::Horse);
        for variant in (0u8..=8).chain([255]) {
            horse.extra.variant = variant;
            let color = HORSE_COLORS[usize::from(variant).min(HORSE_COLORS.len() - 1)];
            for baby in [false, true] {
                horse.extra.age = if baby { -24_000 } else { 0 };
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/horse/horse_{color}{suffix}");
                assert_eq!(crate::mobs::equine::texture(&horse), expected.as_str());
            }
        }
        for variant2 in (0u8..=6).chain([255]) {
            horse.extra.variant2 = variant2;
            let mk = HORSE_MARKINGS[usize::from(variant2).min(HORSE_MARKINGS.len() - 1)];
            for baby in [false, true] {
                horse.extra.age = if baby { -24_000 } else { 0 };
                let suffix = if baby { "_baby" } else { "" };
                let expected =
                    (!mk.is_empty()).then(|| format!("entity/horse/horse_markings_{mk}{suffix}"));
                assert_eq!(crate::mobs::equine::markings(&horse), expected.as_deref());
            }
        }
        for (species, stem) in [
            (Species::Donkey, "entity/horse/donkey"),
            (Species::Mule, "entity/horse/mule"),
            (Species::SkeletonHorse, "entity/horse/horse_skeleton"),
            (Species::Camel, "entity/camel/camel"),
            (Species::ZombieHorse, "entity/horse/horse_zombie"),
        ] {
            let mut m = mob_of_species(species);
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(m.is_baby(), baby);
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("{stem}{suffix}");
                assert_eq!(crate::mobs::equine::texture(&m), expected.as_str());
            }
        }
        assert_eq!(
            crate::mobs::equine::texture(&mob_of_species(Species::CamelHusk)),
            "entity/camel/camel_husk"
        );

        // Llama coat & decor.
        const LLAMA_COATS: [&str; 4] = ["creamy", "white", "brown", "gray"];
        assert_eq!(crate::mobs::llama::VARIANTS, LLAMA_COATS);
        let mut llama = mob_of_species(Species::Llama);
        for variant in (0u8..=5).chain([255]) {
            llama.extra.variant = variant;
            let coat = LLAMA_COATS[usize::from(variant).min(LLAMA_COATS.len() - 1)];
            for baby in [false, true] {
                llama.extra.age = if baby { -24_000 } else { 0 };
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/llama/llama_{coat}{suffix}");
                assert_eq!(crate::mobs::llama::texture(&llama), expected.as_str());
            }
        }
        llama.extra.age = 0;
        let carpet_layers = vec![("entity/equipment/llama_body/red".to_owned(), None)];
        let worn_carpet = super::WornArmor {
            body: Some(&carpet_layers),
            ..Default::default()
        };
        assert_eq!(
            super::layers(&llama, 0.0, &worn_carpet)
                .iter()
                .map(|l| (l.model.as_ref(), l.texture.as_ref()))
                .collect::<Vec<_>>(),
            [("llama#decor", "entity/equipment/llama_body/red")]
        );
        llama.extra.age = -24_000;
        assert!(super::layers(&llama, 0.0, &worn_carpet).is_empty());
        assert!(crate::mobs::llama::trader_decor(&llama).is_none());
        let mut trader = mob_of_species(Species::TraderLlama);
        for (baby, model, tex) in [
            (
                false,
                "llama#decor",
                "entity/equipment/llama_body/trader_llama",
            ),
            (
                true,
                "llama_baby#decor",
                "entity/equipment/llama_body/trader_llama_baby",
            ),
        ] {
            trader.extra.age = if baby { -24_000 } else { 0 };
            let decor = crate::mobs::llama::trader_decor(&trader).expect("trader decor");
            assert_eq!(decor.0, model);
            assert_eq!(decor.1, tex);
        }

        // Panda adult & baby genes.
        const PANDA_GENES: [&str; 7] = [
            "normal",
            "lazy",
            "worried",
            "playful",
            "brown",
            "weak",
            "aggressive",
        ];
        assert_eq!(crate::mobs::panda::GENES, PANDA_GENES);
        let mut panda = mob_of_species(Species::Panda);
        for gene in (0u8..=8).chain([255]) {
            panda.extra.variant = gene;
            panda.extra.variant2 = gene;
            let name = PANDA_GENES[usize::from(gene).min(PANDA_GENES.len() - 1)];
            for baby in [false, true] {
                panda.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(panda.is_baby(), baby);
                let expected = match (baby, name) {
                    (false, "normal") => "entity/panda/panda".to_string(),
                    (false, g) => format!("entity/panda/panda_{g}"),
                    (true, "normal") => "entity/panda/panda_baby".to_string(),
                    (true, g) => format!("entity/panda/{g}_panda_baby"),
                };
                assert_eq!(
                    crate::mobs::panda::texture(&panda),
                    expected.as_str(),
                    "panda gene={gene} baby={baby}"
                );
            }
        }

        // Shulker shell colors (0..=15 dyed, 16..=127 undyed, negative i8 -> white).
        let mut shulker = mob_of_species(Species::Shulker);
        for (i, color) in DYE_COLORS.iter().enumerate() {
            shulker.extra.color = i as u8;
            let expected = format!("entity/shulker/shulker_{color}");
            assert_eq!(crate::mobs::shulker::texture(&shulker), expected.as_str());
        }
        for undyed in [16u8, 17, 127] {
            shulker.extra.color = undyed;
            assert_eq!(
                crate::mobs::shulker::texture(&shulker),
                "entity/shulker/shulker"
            );
        }
        for neg in [128u8, 255] {
            shulker.extra.color = neg;
            assert_eq!(
                crate::mobs::shulker::texture(&shulker),
                "entity/shulker/shulker_white"
            );
        }

        // Happy ghast harnesses.
        for color in DYE_COLORS.iter().copied().chain(["custom"]) {
            let item = format!("minecraft:{color}_harness");
            let tex = crate::mobs::happy_ghast::harness_texture(&item).expect("harness");
            let expected = format!("entity/equipment/happy_ghast_body/{color}_harness");
            assert_eq!(tex.as_ref(), expected.as_str());
        }
        assert!(crate::mobs::happy_ghast::harness_texture("minecraft:saddle").is_none());

        // Nautilus body & armour.
        let mut nautilus = mob_of_species(Species::Nautilus);
        for (baby, expected) in [
            (false, "entity/nautilus/nautilus"),
            (true, "entity/nautilus/nautilus_baby"),
        ] {
            nautilus.extra.age = if baby { -24_000 } else { 0 };
            assert_eq!(crate::mobs::nautilus::texture(&nautilus), expected);
        }
        let mut zombie_nautilus = mob_of_species(Species::ZombieNautilus);
        for (variant, expected) in [
            (0u8, "entity/nautilus/zombie_nautilus"),
            (1, "entity/nautilus/zombie_nautilus_coral"),
            (255, "entity/nautilus/zombie_nautilus"),
        ] {
            zombie_nautilus.extra.variant = variant;
            assert_eq!(crate::mobs::nautilus::texture(&zombie_nautilus), expected);
        }
        nautilus.extra.age = 0;
        let shell_layers = vec![("entity/equipment/nautilus_body/gold".to_owned(), None)];
        let worn_shell = super::WornArmor {
            body: Some(&shell_layers),
            ..Default::default()
        };
        assert_eq!(
            super::layers(&nautilus, 0.0, &worn_shell)
                .iter()
                .map(|l| (l.model.as_ref(), l.texture.as_ref()))
                .collect::<Vec<_>>(),
            [("nautilus_armor#main", "entity/equipment/nautilus_body/gold")]
        );
        assert!(super::layers(&nautilus, 0.0, &super::WornArmor::default()).is_empty());
    }

    /// horizon-rust/horizon#29147: the horse armour's body is the horse's own box, so it has to
    /// draw nearer to the camera than the markings (`VIEW_OFFSET_Z_LAYERING`), which blend in
    /// after it with improved transparency on. A screen's preview draws in layer order and has
    /// no camera to move toward.
    #[test]
    fn horse_armour_draws_in_front_of_the_markings() {
        let face = serde_json::json!({"children": {"body": {"polygons": [
            [[-5.0, 3.0, -17.0, 0.0, 0.0], [5.0, 3.0, -17.0, 1.0, 0.0],
             [5.0, 13.0, -17.0, 1.0, 1.0], [-5.0, 13.0, -17.0, 0.0, 1.0]]]}}});
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:horse".into();
        kind.species = Species::Horse;
        kind.model = Arc::new(Part::parse("root", &face));
        for layer in ["horse#main", "horse#saddle", "horse_armor#main"] {
            kind.layers.insert(layer.into(), kind.model.clone());
        }
        let mut horse = Mob::new(
            1,
            Arc::new(kind),
            horizon_core::geometry::Vec3::new(3.0, 64.0, -5.0),
            30.0,
        );
        // White dots, a saddle and leather armour: a dyed base and its overlay.
        horse.extra.variant2 = 3;
        horse.extra.set_saddled(true);
        let leather = [
            (
                "entity/equipment/horse_body/leather".to_owned(),
                Some(0x00FF_FFFF),
            ),
            (
                "entity/equipment/horse_body/leather_overlay".to_owned(),
                None,
            ),
        ];
        let worn = super::WornArmor {
            body: Some(&leather[..]),
            ..Default::default()
        };
        let data = super::empty_mob_data();
        let draw = || {
            let mut out = Vec::new();
            super::render_with(
                &horse,
                1.0,
                glam::DVec3::new(0.0, 65.6, 0.0),
                &|_| Some([0.0, 0.0, 1.0, 1.0]),
                0xF0_00F0,
                &data,
                &worn,
                &[],
                &mut out,
            );
            // The body, the markings, the saddle and the armour's two layers.
            assert_eq!(out.len(), 5 * 4);
            out.chunks(4)
                .map(|quad| std::array::from_fn::<_, 4, _>(|i| glam::Vec3::from_array(quad[i].pos)))
                .collect::<Vec<_>>()
        };
        let world = draw();
        assert_eq!(world[0], world[1], "the markings lie on the body");
        for layer in &world[2..] {
            for (equipment, marking) in layer.iter().zip(&world[1]) {
                let expected = *marking * (4095.0 / 4096.0);
                assert!(
                    equipment.abs_diff_eq(expected, 2e-6),
                    "{equipment} is not {marking} moved toward the camera"
                );
                assert!(equipment.length() < marking.length());
            }
        }
        let preview = crate::mobs::cem_anim::in_gui(draw);
        assert!(preview.iter().all(|layer| *layer == world[0]));
    }

    #[test]
    fn a_player_cape_uses_the_cem_model_and_animation() {
        let root = std::env::temp_dir().join(format!("horizon-cape-cem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cem_dir = root.join("assets/minecraft/optifine/cem");
        std::fs::create_dir_all(&cem_dir).unwrap();
        std::fs::write(
            cem_dir.join("player_cape.jem"),
            r#"{"models": [{"part": "cape", "id": "cape", "translate": [0, 0, 0],
                "boxes": [{"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}],
                "animations": [{"cape.tx": "16"}]}]}"#,
        )
        .unwrap();
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:player".into();
        kind.species = Species::Mannequin;
        kind.anim = crate::mobs::Anim::Humanoid { zombie_arms: false };
        kind.model = Arc::new(Part::parse(
            "root",
            &serde_json::json!({"children": {"body": {}}}),
        ));
        let cape = serde_json::json!({"children": {"cape": {"pose": [0.0, 0.0, 0.0], "polygons": [
            [[0.0, 0.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, 0.0],
             [1.0, 0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0, 1.0]]]}}});
        kind.layers
            .insert("player#cape".into(), Arc::new(Part::parse("root", &cape)));
        let kind = Arc::new(kind);
        let m = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
        let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
        let types = [(kind.id.clone(), kind)].into_iter().collect();
        let cem = crate::mobs::cem::CemModels::load(&source, &types);
        std::fs::remove_dir_all(&root).unwrap();
        let data = super::empty_mob_data();
        *data.cem.write().unwrap() = Arc::new(cem);
        let mut out = Vec::new();
        super::cape(
            &m,
            0.0,
            glam::Mat4::IDENTITY,
            [0.0, 0.0, 1.0, 1.0],
            0xF0_00F0,
            &data,
            &|_| None,
            &mut out,
        );
        assert_eq!(out.len(), 24, "the jem's box replaces the vanilla quad");
        let max_x = out.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
        assert!(
            max_x > 0.9,
            "the cape animation moved the box: max x {max_x}"
        );
    }
}
