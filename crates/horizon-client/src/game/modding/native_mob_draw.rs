//! Mobs and players drawn with the mods' render hooks on the client, the pair NeoForge has around
//! a living entity's render: `render_player_pre` (a player's, `RenderPlayerEvent.Pre`) then
//! `render_living_pre` (`RenderLivingEvent.Pre`) before its model, each with the entity's render
//! state and a [`BlockEntityDraw`] posed at its feet and turned with its body, so a mod draws with
//! the helpers block entities draw with; then its model and vanilla layers, or in their place the
//! renderer a mod registered for its type (`register_entity_renderers`); after them, the layers mods added
//! to its type or player model (`register_entity_layers`, `EntityRenderersEvent.AddLayers`), then
//! `render_living_post` and `render_player_post`. A canceled pre hook skips the entity's model,
//! name tag, and leash this frame (they ask [`Game::render_canceled`], which the frame's entity
//! pass starts afresh), while flames and entity shadows are still submitted.
pub use mod_api::game::{MobRender, PlayerRender};

use super::{Game, native_block_entity_draw::BlockEntityDraw};
use glam::{DVec3, Mat4};
use horizon_client::{
    block_entity_render::diffuse_lights,
    fast_hash::{FxHashMap, FxHashSet},
    mesher::Vertex,
    mobs::{Mob, anim, render},
};
use mod_api::{
    EntityRenderState, EquipmentRender, FirstPersonBody, HiddenParts, HookId, PosedParts,
};
use std::cell::RefCell;

/// Which of the four mob/player render hooks have at least one listener this frame.
#[derive(Clone, Copy, Default)]
pub(in crate::game) struct MobRenderHooks {
    living_pre: bool,
    living_post: bool,
    player_pre: bool,
    player_post: bool,
}

impl MobRenderHooks {
    #[inline]
    pub(in crate::game) fn any_pre(self) -> bool {
        self.living_pre || self.player_pre
    }
    #[inline]
    pub(in crate::game) fn any_post(self) -> bool {
        self.living_post || self.player_post
    }
    #[inline]
    pub(in crate::game) fn asks_living_pre(self) -> bool {
        self.living_pre
    }
    #[inline]
    pub(in crate::game) fn asks_living_post(self) -> bool {
        self.living_post
    }
    #[inline]
    pub(in crate::game) fn any_post_for(self, is_player: bool) -> bool {
        self.living_post || (is_player && self.player_post)
    }
}

/// What the frame's entity pass decided about the mods' render hooks: which hooks have
/// listeners (asked once a frame), whether any listens to `render_worn_equipment`, and the
/// entities a pre hook canceled.
#[derive(Default)]
struct EntityFrame {
    listened: MobRenderHooks,
    equipment: bool,
    appearance: bool,
    tint: bool,
    model_posed: bool,
    canceled: FxHashSet<u32>,
    mob_states: FxHashMap<(usize, usize, u32, u32), EntityRenderState>,
}

thread_local! {
    /// The frame being drawn on this thread.
    static FRAME: RefCell<EntityFrame> = RefCell::default();
}

/// Starts a frame's entity pass: asks once which render hooks have listeners, and
/// forgets the last frame's canceled entities.
pub(in crate::game) fn begin_entity_frame() {
    let hooks = MobRenderHooks {
        living_pre: mod_api::__private::listened(HookId::RenderLivingPre),
        living_post: mod_api::__private::listened(HookId::RenderLivingPost),
        player_pre: mod_api::__private::listened(HookId::RenderPlayerPre),
        player_post: mod_api::__private::listened(HookId::RenderPlayerPost),
    };
    super::native_thing_draw::begin_entity_frame();
    let equipment = mod_api::__private::listened(HookId::RenderWornEquipment);
    let appearance = mod_api::__private::listened(HookId::RenderWornAppearance);
    let tint = mod_api::__private::listened(HookId::RenderLivingTint);
    let model_posed = mod_api::__private::listened(HookId::LivingModelPosed);
    FRAME.with_borrow_mut(|frame| {
        frame.listened = hooks;
        frame.equipment = equipment;
        frame.appearance = appearance;
        frame.tint = tint;
        frame.model_posed = model_posed;
        frame.canceled.clear();
        frame.mob_states.clear();
    });
}

/// The entity id a mod is told for a drawn mob. This window's own player is
/// drawn from a model made for the frame (`Mob::new(0, ..)`), so it is told
/// `own_id` instead of the model's 0; every other entity carries its own id.
pub(super) fn render_id(mob_id: u32, local: bool, own_id: i32) -> u32 {
    match local {
        true if own_id != 0 => super::wire_entity_id_to_u32(own_id),
        _ => mob_id,
    }
}

/// The render state of `m` at `partial` (`LivingEntityRenderer.extractRenderState`),
/// told as entity `id`.
pub(super) fn mob_render<'a>(m: &'a Mob, id: u32, partial: f32) -> MobRender<'a> {
    let body = anim::body_rot(m, partial);
    // The walk cycle, head turn and age as the vanilla models read them:
    // no walking while riding or dead, a baby's legs three times as far
    // (`WalkAnimationState.position(partial)`, `positionScale`).
    let pose = anim::state(m, partial);
    MobRender {
        id,
        kind: &m.kind.id,
        custom_name: m.custom_name.as_deref(),
        baby: m.is_baby(),
        partial,
        age: pose.age,
        body_yaw: body,
        head_yaw: pose.y_rot,
        pitch: pose.x_rot,
        walk_position: pose.pos,
        walk_speed: pose.speed,
        hurt_time: m.hurt_time,
        death_time: m.death_time,
        on_ground: m.on_ground,
    }
}

/// The frame of `m` at `partial` an entity renderer or layer reads, told as entity `id`:
/// `LivingEntityRenderer.extractRenderState`'s `LivingEntityRenderState`.
pub(super) fn entity_render_state(m: &Mob, id: u32, partial: f32) -> EntityRenderState {
    render::entity_render_state(m, id, partial)
}

/// The pose a mod's mob model starts from: at the feet, `at` (relative to the
/// camera), turned with the body so +z is the way it faces, +x its left and +y
/// up, in blocks.
pub(super) fn mob_pose(at: DVec3, body_yaw: f32) -> Mat4 {
    Mat4::from_translation(at.as_vec3()) * Mat4::from_rotation_y((-body_yaw).to_radians())
}

impl Game<'_> {
    pub(super) fn modified_entity_render_state(
        &self,
        mob: &Mob,
        id: u32,
        partial: f32,
    ) -> EntityRenderState {
        if !super::native_entity_render_state_modifiers::enabled() {
            return entity_render_state(mob, id, partial);
        }
        let key = (
            self as *const _ as usize,
            mob as *const Mob as usize,
            id,
            partial.to_bits(),
        );
        if let Some(state) = FRAME.with_borrow(|frame| frame.mob_states.get(&key).cloned()) {
            return state;
        }
        let state = self.modified_entity_render_state_uncached(mob, id, partial);
        FRAME.with_borrow_mut(|frame| {
            frame.mob_states.insert(key, state.clone());
        });
        state
    }

    pub(super) fn modified_entity_render_state_uncached(
        &self,
        mob: &Mob,
        id: u32,
        partial: f32,
    ) -> EntityRenderState {
        let mut state = entity_render_state(mob, id, partial);
        if let Some(entity) = self.entity(id) {
            super::native_entity_render_state_modifiers::apply(
                self,
                entity,
                mob.kind.id.as_str(),
                &mut state,
            );
        }
        state
    }

    pub(in crate::game) fn clear_entity_render_state_cache() {
        FRAME.with_borrow_mut(|frame| frame.mob_states.clear());
    }

    /// Ask before the local player's span is classified as world-visible or shadow-only.
    pub(super) fn first_person_body(&self, partial: f32) -> Option<FirstPersonBody> {
        if self.own_body_in_view()
            || self.spectator()
            || !mod_api::__private::listened(HookId::RenderFirstPersonBody)
            || !self
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying())
        {
            return None;
        }
        let mob = self.player_model.as_ref()?;
        let player = self.modified_entity_render_state(
            mob,
            render_id(mob.id, true, self.own_entity_id()),
            partial,
        );
        let mut body = FirstPersonBody::default();
        self.native_render_first_person_body(&player, self.riding.is_some(), &mut body);
        if !body.offset.into_iter().all(f32::is_finite) {
            body.offset = [0.0; 3];
        }
        body.show.then_some(body)
    }

    /// Which of the four render hooks have listeners this frame (asked once, when the frame's
    /// entity pass began): with none for a phase, nothing is posed or built for it per entity.
    pub(super) fn mob_render_listened(&self) -> MobRenderHooks {
        FRAME.with_borrow(|frame| frame.listened)
    }
    /// Whether a mod's pre hook canceled the drawing of entity `id` this frame: the model, name
    /// tag, and leash passes leave it out too, while flames and entity shadows are still submitted
    /// (matching vanilla/NeoForge where `EntityRenderDispatcher` submits them outside
    /// `RenderLivingEvent.Pre`). An entity that isn't living is left out by those passes too
    /// (`native_thing_draw`).
    pub(in crate::game) fn render_canceled(&self, id: u32) -> bool {
        FRAME.with_borrow(|frame| !frame.canceled.is_empty() && frame.canceled.contains(&id))
    }
    /// Whether this window's own player was canceled this frame.
    pub(in crate::game) fn own_render_canceled(&self) -> bool {
        self.render_canceled(super::wire_entity_id_to_u32(self.own_entity_id()))
    }
    /// Whether a mod's `render_entity_flames_pre` leaves out the flames of the burning entity
    /// `id` of type `kind`, asked as they are about to be drawn.
    pub(in crate::game) fn entity_flames_hidden(&self, id: u32, kind: &str) -> bool {
        if !mod_api::__private::listened(HookId::RenderEntityFlamesPre) {
            return false;
        }
        let mut canceled = false;
        self.native_render_entity_flames_pre(id, kind, &mut canceled);
        canceled
    }
    /// Whether [`Game::entity_flames_hidden`] leaves out this window's own player's flames.
    pub(in crate::game) fn own_flames_hidden(&self) -> bool {
        let id = super::wire_entity_id_to_u32(self.own_entity_id());
        self.entity_flames_hidden(id, "minecraft:player")
    }
    /// Leaves entity `id` out of the rest of this frame ([`Game::render_canceled`]).
    pub(super) fn cancel_render(&self, id: u32) {
        FRAME.with_borrow_mut(|frame| frame.canceled.insert(id));
    }
    /// The mobs of the level a pre hook didn't cancel this frame.
    pub(in crate::game) fn drawn_mobs(&self) -> impl Iterator<Item = &Mob> {
        self.mobs.iter().filter(|m| !self.render_canceled(m.id))
    }
    /// The mods' pre hooks for `mob`, before any of its model is drawn, lit by `light` (packed as
    /// the entity pass packs it): `render_player_pre` for a player (`who`: its name, and whether
    /// it is this window's own), then `render_living_pre`, each from a draw posed at the feet and
    /// turned with the body, whose geometry is kept. None when one canceled: the entity draws
    /// nothing more this frame and its post hooks aren't asked, but for a player whose living pre
    /// alone canceled, whose `render_player_post` is asked here. Else the parts of the vanilla
    /// model the hooks hid. `hooks` is the frame's [`Game::mob_render_listened`].
    pub(super) fn mod_render_pre(
        &self,
        mob: &Mob,
        who: Option<PlayerRender<'_>>,
        hooks: MobRenderHooks,
        partial: f32,
        camera: DVec3,
        light: u32,
        mut hidden: HiddenParts,
        out: &mut Vec<Vertex>,
    ) -> Option<HiddenParts> {
        if !hooks.any_pre() {
            return Some(hidden);
        }
        let local = who.as_ref().is_some_and(|who| who.local);
        let mut canceled = false;
        if hooks.player_pre
            && let Some(who) = &who
        {
            self.mod_entity_draw(mob, local, partial, camera, light, out, |render, draw| {
                self.native_render_player_pre(render, who, draw, &mut hidden, &mut canceled);
            });
        }
        if !canceled && hooks.living_pre {
            self.mod_entity_draw(mob, local, partial, camera, light, out, |render, draw| {
                self.native_render_living_pre(render, draw, &mut hidden, &mut canceled);
            });
            if canceled
                && hooks.player_post
                && let Some(who) = &who
            {
                self.mod_entity_draw(mob, local, partial, camera, light, out, |render, draw| {
                    self.native_render_player_post(render, who, None, draw);
                });
            }
        }
        if !canceled {
            return Some(hidden);
        }
        let id = render_id(mob.id, local, self.own_entity_id());
        self.cancel_render(id);
        None
    }
    /// What the mods' `render_worn_equipment` left of what `mob` wears and holds, asked after
    /// its pre hooks didn't cancel (`local` marks this window's own player): a scope that draws
    /// its armour, body, wings and held items that way until it is dropped, or None when no mod
    /// listens or none hid or tinted anything.
    pub(super) fn mod_render_equipment(
        &self,
        mob: &Mob,
        local: bool,
        partial: f32,
    ) -> Option<render::EquipmentScope> {
        // Every mob in view each frame: only when a mod listens.
        if !FRAME.with_borrow(|frame| frame.equipment) {
            return None;
        }
        let entity = mob_render(mob, render_id(mob.id, local, self.own_entity_id()), partial);
        let mut equipment = EquipmentRender::new();
        self.native_render_worn_equipment(&entity, &mut equipment);
        (!equipment.is_empty()).then(|| render::EquipmentScope::enter(equipment))
    }
    /// What the mods' `render_worn_appearance` replaced in `mob`'s armour, asked after its pre
    /// hooks didn't cancel (`local` marks this window's own player): a scope that draws it so
    /// until it is dropped, or None when no mod listens or none replaced anything.
    pub(super) fn mod_render_appearance(
        &self,
        mob: &Mob,
        local: bool,
        partial: f32,
    ) -> Option<render::AppearanceScope> {
        if !FRAME.with_borrow(|frame| frame.appearance) {
            return None;
        }
        let entity = mob_render(mob, render_id(mob.id, local, self.own_entity_id()), partial);
        let mut appearance = mod_api::WornAppearance::new();
        self.native_render_worn_appearance(&entity, &mut appearance);
        self.appearance_scope(appearance)
    }
    /// The scope that draws `appearance`, without the item ids the game doesn't have (those
    /// slots keep the worn item); None when nothing is replaced.
    pub(super) fn appearance_scope(
        &self,
        appearance: mod_api::WornAppearance,
    ) -> Option<render::AppearanceScope> {
        use mod_api::EquipmentRenderSlot as Worn;
        let mut known = mod_api::WornAppearance::new();
        for slot in [Worn::Head, Worn::Chest, Worn::Legs, Worn::Feet] {
            let Some(look) = appearance.slot(slot) else {
                continue;
            };
            // The setters refuse nothing here: an armour slot and ids the first set took.
            if let Some(dye) = look.dye {
                let _ = known.set_dye(slot, dye);
            }
            if let Some(trim) = &look.trim {
                let _ = known.set_trim(slot, trim.clone());
            }
            if let Some(item) = &look.item
                && self.items().get(item).is_some()
            {
                let _ = known.set_item(slot, item.clone());
            }
        }
        (!known.is_empty()).then(|| render::AppearanceScope::enter(known))
    }
    /// The tint the mods' `render_living_tint` gave `mob`'s own model, asked after its pre hooks
    /// didn't cancel (`local` marks this window's own player): a scope that draws its model in it
    /// until it is dropped, or None when no mod listens or the tint stayed white.
    pub(super) fn mod_render_tint(
        &self,
        mob: &Mob,
        local: bool,
        partial: f32,
    ) -> Option<render::ModelTintScope> {
        // Every mob in view each frame: only when a mod listens.
        if !FRAME.with_borrow(|frame| frame.tint) {
            return None;
        }
        let entity = mob_render(mob, render_id(mob.id, local, self.own_entity_id()), partial);
        let mut tint = u32::MAX;
        self.native_render_living_tint(&entity, &mut tint);
        (tint != u32::MAX).then(|| render::ModelTintScope::enter(tint))
    }
    /// Enables `living_model_posed` for living models posed while the returned scope is held,
    /// returning `None` when no mod listens so the no-mod path allocates nothing.
    pub(super) fn mod_model_posed_scope(&self, local: bool) -> Option<render::ModelPosedScope> {
        if !FRAME.with_borrow(|frame| frame.model_posed)
            && !mod_api::__private::listened(HookId::LivingModelPosed)
        {
            return None;
        }
        let id_override = local
            .then(|| u32::try_from(self.own_entity_id()).ok())
            .flatten();
        Some(render::ModelPosedScope::enter(
            self.loop_context.clone(),
            id_override,
        ))
    }
    /// The renderer a mod registered for `mob`'s type (`register_entity_renderers`), drawn in place
    /// of its model and its vanilla layers, from a draw at its feet, not turned: true when it
    /// drew. False when none is registered for the type, and when it fails this frame (then it is
    /// asked no more until resources reload): the type draws its own model.
    pub(super) fn mod_living_renderer_geometry(
        &self,
        mob: &Mob,
        partial: f32,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let Some(resolved) = super::native_entity_renderers::living_renderer(mob) else {
            return false;
        };
        let entity = self.modified_entity_render_state(mob, mob.id, partial);
        let feet = mob.presentation_pose().feet(partial);
        let block = [feet.x, feet.y, feet.z].map(|c| c.floor() as i32);
        self.mod_entity_renderer_geometry(
            &resolved,
            &entity,
            render::entity_transform(mob),
            feet - camera,
            block,
            light,
            out,
        )
    }
    /// The layers mods added to `mob`'s type or player model (`register_entity_layers`), drawn
    /// after its vanilla model and layers: `layers`, looked up once for the mob by
    /// `entity_layer_plan`, whose answer also decided whether the draw kept its parts. `who` is
    /// set for a player, and `parts` are the humanoid parts as the vanilla draw posed them this
    /// frame, kept by it. Returns the vertex ranges of any redrawn [`mod_api::StockLayer::Wings`].
    pub(in crate::game) fn mod_layer_geometry(
        &self,
        mob: &Mob,
        who: Option<PlayerRender<'_>>,
        parts: Option<PosedParts>,
        layers: Option<super::native_entity_layers::Layers>,
        stock: super::native_entity_layers::StockLayerContext<'_>,
        partial: f32,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) -> Vec<std::ops::Range<usize>> {
        let Some(layers) = layers else {
            return Vec::new();
        };
        let local = who.as_ref().is_some_and(|who| who.local);
        let id = render_id(mob.id, local, self.own_entity_id());
        let parts = parts.as_ref();
        self.registered_layer_geometry(mob, id, &layers, parts, stock, partial, camera, light, out)
    }
    /// The mods' post hooks for `mob`, whose pre hooks weren't canceled: `render_living_post`,
    /// then, for a player (`who`), `render_player_post`. Asked whether or not its layers drew (a
    /// spectating player draws none). `parts` are the humanoid parts as the vanilla draw posed
    /// them this frame, kept by it.
    pub(super) fn mod_render_post(
        &self,
        mob: &Mob,
        who: Option<PlayerRender<'_>>,
        parts: Option<PosedParts>,
        partial: f32,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let hooks = self.mob_render_listened();
        // Every mob in view each frame: only when a mod listens to a post hook.
        if !hooks.any_post() {
            return;
        }
        let local = who.as_ref().is_some_and(|who| who.local);
        if hooks.living_post {
            self.mod_entity_draw(mob, local, partial, camera, light, out, |render, draw| {
                self.native_render_living_post(render, parts.as_ref(), draw);
            });
        }
        if hooks.player_post
            && let Some(who) = &who
        {
            self.mod_entity_draw(mob, local, partial, camera, light, out, |render, draw| {
                self.native_render_player_post(render, who, parts.as_ref(), draw);
            });
        }
    }
    /// Gives `hook` the frame of `mob` and a draw posed at its feet, whose geometry is added to
    /// `out`. `local` marks this window's own player, whose frame carries its own entity id.
    fn mod_entity_draw(
        &self,
        mob: &Mob,
        local: bool,
        partial: f32,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
        hook: impl FnOnce(&MobRender<'_>, &mut BlockEntityDraw),
    ) {
        let render = mob_render(mob, render_id(mob.id, local, self.own_entity_id()), partial);
        let feet = mob.presentation_pose().feet(partial);
        self.mod_living_draw(&render, feet, camera, light, out, |draw| {
            hook(&render, draw);
        });
    }
    /// Gives `hook` a draw posed at `feet`, turned with the body of `render`, whose geometry is
    /// added to `out`.
    pub(super) fn mod_living_draw(
        &self,
        render: &MobRender<'_>,
        feet: DVec3,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
        hook: impl FnOnce(&mut BlockEntityDraw),
    ) {
        let mut draw = BlockEntityDraw::posed(
            render.partial,
            self.world.game_time,
            light,
            [feet.x, feet.y, feet.z].map(|c| c.floor() as i32),
            mob_pose(feet - camera, render.body_yaw),
            diffuse_lights(self.nether_lighting()),
            std::mem::take(out),
        )
        .animated(self.animation_time());
        hook(&mut draw);
        *out = draw.into_vertices();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-5
    }

    #[test]
    fn this_windows_player_is_told_its_own_entity_id() {
        // The frame's model has id 0; the server gave this window 4321.
        assert_eq!(render_id(0, true, 4321), 4321);
    }

    #[test]
    fn every_other_entity_keeps_its_own_id() {
        assert_eq!(render_id(90, false, 4321), 90);
        assert_eq!(render_id(0, false, 4321), 0);
    }

    #[test]
    fn a_missing_own_id_leaves_the_models_id() {
        assert_eq!(render_id(7, true, 0), 7);
    }

    #[test]
    fn a_high_bit_own_id_is_preserved() {
        let high_bit = 0x8000_0007u32;
        assert_eq!(
            render_id(0, true, super::super::entity_id_to_wire(high_bit)),
            high_bit
        );
    }

    #[test]
    fn the_pose_faces_where_the_body_faces() {
        // Entity yaw 0 faces south (+z), 90 west (-x), 180 north, 270 east.
        for (yaw, ahead, left) in [
            (0.0, Vec3::Z, Vec3::X),
            (90.0, Vec3::NEG_X, Vec3::Z),
            (180.0, Vec3::NEG_Z, Vec3::NEG_X),
            (270.0, Vec3::X, Vec3::NEG_Z),
        ] {
            let pose = mob_pose(DVec3::ZERO, yaw);
            assert!(close(pose.transform_vector3(Vec3::Z), ahead), "{yaw}");
            assert!(close(pose.transform_vector3(Vec3::X), left), "{yaw}");
            assert!(close(pose.transform_vector3(Vec3::Y), Vec3::Y), "{yaw}");
        }
    }

    #[test]
    fn the_pose_starts_at_the_feet() {
        let at = DVec3::new(3.0, -1.5, 0.25);
        let pose = mob_pose(at, 37.0);
        assert!(close(pose.transform_point3(Vec3::ZERO), at.as_vec3()));
    }
}
