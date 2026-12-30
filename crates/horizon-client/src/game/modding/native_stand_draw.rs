//! The mods' render hooks and layers on armour stands. A stand is no `Mob`: it draws through a route
//! of its own (`armor_stands.rs`), while vanilla's `ArmorStandRenderer` is a living renderer like any
//! other. So the stand's draw asks here for what `native_mob_draw` and `native_entity_layers` ask of
//! a mob: `render_living_pre` before its model, the layers mods added to `minecraft:armor_stand`
//! after its vanilla ones, then `render_living_post`.
use super::{Game, native_entity_layers::Layers, native_mob_draw::mob_pose};
use glam::{DVec3, Mat4};
use horizon_client::{entities::ArmorStand, mesher::Vertex};
use mod_api::{EntityRenderState, EntityTransform, HiddenParts, PosedParts, game::MobRender};

/// What the mods want of this frame's armour stands: asked once for all of them, so a stand with no
/// layer and no listener costs a frame one branch.
pub(super) struct StandHooks {
    pre: bool,
    post: bool,
    layers: Option<Layers>,
}

impl StandHooks {
    /// Whether anything reads the stand's posed parts.
    pub(super) fn reads_parts(&self) -> bool {
        self.post || self.layers.is_some()
    }
}

/// Where and how one frame draws one stand.
#[derive(Clone, Copy)]
pub(super) struct StandFrame {
    pub(super) partial: f32,
    pub(super) camera: DVec3,
    /// Packed as the entity pass packs it.
    pub(super) light: u32,
    /// The pose the game draws the stand's model in (`setupRotations`, its hit wobble included).
    pub(super) model: Mat4,
}

/// The stand's render state as the render hooks have it. Its head follows its own pose
/// (`getHeadPose`), never its head yaw, so `head_yaw` is 0. `name` is its custom name.
fn stand_render<'a>(a: &ArmorStand, name: Option<&'a str>, partial: f32) -> MobRender<'a> {
    MobRender {
        id: a.id,
        kind: super::armor_stands::TYPE_ID,
        custom_name: name,
        baby: a.small,
        partial,
        age: a.age as f32 + partial,
        body_yaw: a.render_yaw(partial),
        head_yaw: 0.0,
        pitch: a.previous_pitch + (a.pitch - a.previous_pitch) * partial,
        walk_position: 0.0,
        walk_speed: 0.0,
        hurt_time: a.hurt_time,
        death_time: a.death_time,
        on_ground: a.on_ground,
    }
}

/// The stand's render state as its layers have it (`LivingEntityRenderState`): a small stand is
/// vanilla's baby (`ArmorStand.isBaby`).
fn stand_state(a: &ArmorStand, in_water: bool, partial: f32) -> EntityRenderState {
    let render = stand_render(a, None, partial);
    let living = mod_api::__private::built::LivingRenderState {
        body_rot: render.body_yaw,
        y_rot: render.head_yaw,
        x_rot: render.pitch,
        death_time: if a.death_time > 0 {
            a.death_time as f32 + partial
        } else {
            0.0
        },
        walk_animation_pos: 0.0,
        walk_animation_speed: 0.0,
        scale: a.scale,
        age_scale: if a.small { 0.5 } else { 1.0 },
        is_upside_down: false,
        is_baby: a.small,
        is_in_water: in_water,
        has_red_overlay: a.hurt_time > 0 || a.death_time > 0,
        pose: mod_api::Pose::Standing,
        bed_orientation: None,
    };
    mod_api::__private::built::EntityRenderState {
        id: a.id,
        partial,
        age: render.age,
        yaw: render.body_yaw,
        pitch: render.pitch,
        living: Some(living.into()),
        item: None,
        values: Default::default(),
    }
    .into()
}

fn feet(a: &ArmorStand, partial: f32) -> DVec3 {
    let at = a.render_position(f64::from(partial));
    DVec3::new(at.x, at.y, at.z)
}

impl Game<'_> {
    pub(super) fn stand_hooks(&self) -> StandHooks {
        let hooks = self.mob_render_listened();
        StandHooks {
            pre: hooks.asks_living_pre(),
            post: hooks.asks_living_post(),
            layers: self.stand_layers(),
        }
    }

    /// Asks `render_living_pre` about stand `a`: the parts it hid, or None when it canceled the
    /// stand's own drawing this frame, its name tag included ([`Game::render_canceled`]).
    pub(super) fn mod_stand_pre(
        &self,
        hooks: &StandHooks,
        a: &ArmorStand,
        frame: StandFrame,
        out: &mut Vec<Vertex>,
    ) -> Option<HiddenParts> {
        let mut hidden = HiddenParts::default();
        if !hooks.pre {
            return Some(hidden);
        }
        let mut canceled = false;
        self.stand_draw(a, frame, out, |game, render, draw| {
            game.native_render_living_pre(render, draw, &mut hidden, &mut canceled);
        });
        if canceled {
            self.cancel_render(a.id);
            return None;
        }
        Some(hidden)
    }

    /// What the mods' `render_worn_appearance` replaced in stand `a`'s armour: a scope to draw
    /// the stand in, or None when no mod listens or none replaced anything.
    pub(super) fn mod_stand_appearance(
        &self,
        a: &ArmorStand,
        partial: f32,
    ) -> Option<horizon_client::mobs::render::AppearanceScope> {
        if !mod_api::__private::listened(mod_api::HookId::RenderWornAppearance) {
            return None;
        }
        let name = a.custom_name.as_ref().map(|name| name.plain());
        let render = stand_render(a, name.as_deref(), partial);
        let mut appearance = mod_api::WornAppearance::new();
        self.native_render_worn_appearance(&render, &mut appearance);
        self.appearance_scope(appearance)
    }

    /// The layers mods added to the stand's type, then `render_living_post`: after everything
    /// vanilla draws of stand `a`, whose `parts` are as its model drew them.
    pub(super) fn mod_stand_post(
        &self,
        hooks: &StandHooks,
        a: &ArmorStand,
        parts: Option<PosedParts>,
        frame: StandFrame,
        out: &mut Vec<Vertex>,
    ) {
        if let Some(layers) = &hooks.layers {
            self.stand_layer_geometry(a, layers, parts.as_ref(), frame, out);
        }
        if hooks.post {
            self.stand_draw(a, frame, out, |game, render, draw| {
                game.native_render_living_post(render, parts.as_ref(), draw);
            });
        }
    }

    fn stand_draw(
        &self,
        a: &ArmorStand,
        frame: StandFrame,
        out: &mut Vec<Vertex>,
        hook: impl FnOnce(&Self, &MobRender<'_>, &mut super::native_block_entity_draw::BlockEntityDraw),
    ) {
        let name = a.custom_name.as_ref().map(|name| name.plain());
        let render = stand_render(a, name.as_deref(), frame.partial);
        let at = feet(a, frame.partial);
        self.mod_living_draw(&render, at, frame.camera, frame.light, out, |draw| {
            hook(self, &render, draw)
        });
    }

    fn stand_layer_geometry(
        &self,
        a: &ArmorStand,
        layers: &Layers,
        parts: Option<&PosedParts>,
        frame: StandFrame,
        out: &mut Vec<Vertex>,
    ) {
        let mut state = stand_state(a, self.bounds_in_water(a.bounds()), frame.partial);
        if super::native_entity_render_state_modifiers::enabled()
            && let Some(entity) = self.entity(a.id)
        {
            super::native_entity_render_state_modifiers::apply(
                self,
                entity,
                super::armor_stands::TYPE_ID,
                &mut state,
            );
        }
        let at = feet(a, frame.partial);
        let pose = mob_pose(at - frame.camera, a.render_yaw(frame.partial));
        let place = super::native_entity_layers::LayerPlace {
            partial: frame.partial,
            transform: EntityTransform::new(
                [a.position.x, a.position.y, a.position.z],
                [a.previous.x, a.previous.y, a.previous.z],
                [a.yaw, a.pitch],
                Some([a.previous_yaw, a.previous_pitch]),
            ),
            block: at.to_array().map(|c| c.floor() as i32),
            pose,
            step: pose.inverse() * frame.model,
            light: frame.light,
        };
        self.added_layer_geometry(&state, layers, parts, &place, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    #[test]
    fn a_small_stand_is_a_baby_and_its_head_never_turns_with_its_yaw() {
        let mut stand = ArmorStand::new(7, Vec3::new(1.0, 2.0, 3.0), 90.0);
        stand.head_yaw = 45.0;
        stand.previous_head_yaw = 45.0;
        stand.scale = 2.0;
        stand.small = true;
        let render = stand_render(&stand, Some("Bob"), 0.5);
        assert_eq!((render.id, render.kind), (7, "minecraft:armor_stand"));
        assert_eq!(render.custom_name, Some("Bob"));
        assert_eq!((render.body_yaw, render.head_yaw), (90.0, 0.0));
        assert!(render.baby);
        let state = stand_state(&stand, true, 0.5);
        let living = state.living.unwrap();
        assert_eq!((state.id, state.yaw), (7, 90.0));
        assert_eq!((living.scale, living.age_scale), (2.0, 0.5));
        assert!(living.is_baby && living.is_in_water && !living.has_red_overlay);
    }
}
