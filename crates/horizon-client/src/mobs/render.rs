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

#[path = "villager_client.rs"]
pub mod villager_client;
use villager_client::interned;

mod accessories;
mod cem;
mod held;
mod layers;
mod pipeline;
mod scopes;
mod textures;
mod transforms;

pub use accessories::{MAX_STUCK_DRAWN, cape, ears, shoulder_parrot, stuck_in_body, upper_body};
#[cfg(test)]
use accessories::{
    StuckPlacement, cube_bounds, shoulder_parrot_texture, shoulder_parrot_y, snap_to_face,
    stuck_part, stuck_placements,
};
pub use cem::{
    CAPE_PART, drawn_textures, drawn_textures_picking, hide_parts, hides_cape, posed_parts,
    report_unknown_hidden_part,
};
#[cfg(test)]
use cem::{HiddenPartReports, pose_armor};
use cem::{
    cem_key, cem_texture, only_painted_by, painters, paints_with_jem, part_textures, pose_layer,
    posed_body, resolve_layer,
};
pub(super) use held::find_part;
use held::{hand_base, posed_hand};
pub use held::{
    held_item_stack, held_item_transform, held_to_eye_matrix, part_matrix, part_transform,
    scaled_part_transform,
};
pub use layers::layers;
use layers::{humanoid_armor, layers_into};
use pipeline::{armor_slot, energy_swirl, render_visible, render_visible_with_packs};
pub use pipeline::{
    render_armor_only, render_layers, render_layers_with_hidden, render_outline_body, render_posed,
    render_single,
};
pub use scopes::{
    entity_render_state, entity_transform, fire_living_model_posed, shown_draw, tint_vertices,
    tinted,
};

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
pub(super) use textures::VILLAGER_TYPE_IDS;
pub use textures::{
    DYE, DYE_NAMES, VILLAGER_TYPES, abgr, armor_tint, avatar, body, body_color, dye, jeb_wool_rgb,
    layers_shown, sheep_wool_rgb, translucent_body_color,
};
use transforms::body_overlay;
pub use transforms::{MobFrame, base_transform, base_transform_at, creeper_swelling, red_overlay};
#[cfg(test)]
use transforms::{builtin_age_scale, mod_root, pufferfish_bob_y};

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
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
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
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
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
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
    hidden: mod_api::HiddenParts,
    parts: Option<&mut Option<mod_api::PosedParts>>,
    out: &mut Vec<Vertex>,
    skin: &mut super::skin::Skin,
) {
    let packs = packs(data);
    render_skinned_with_packs(
        m, alpha, camera, atlas, light, data, &packs, worn, extra, hidden, parts, out, skin, None,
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
    extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)],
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
            m, alpha, camera, atlas, light, data, worn, extra, hidden, parts, out,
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
        extra,
        Some(body_color(m, alpha)),
        hidden,
        parts,
        out,
        Some(skin),
        false,
        hands,
    );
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

#[cfg(test)]
mod emissive_tests;
#[cfg(test)]
mod random_texture_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod texture_table_tests;
