//! `ExperienceOrbRenderer`: camera-facing orb billboard, or a mod's registered
//! `minecraft:experience_orb` renderer (`register_entity_renderers`) when present.
use super::Game;
use horizon_client::entities::ExperienceOrb;
use horizon_client::mesher::Vertex;

/// One orb's frame: the orb, the pose the frame draws it at, the pose history
/// `EntityTransform::position_at` resamples, and the frame's partial tick.
pub(crate) struct OrbFrame<'a> {
    pub orb: &'a ExperienceOrb,
    /// The interpolated position: where the pose stack starts.
    pub at: [f64; 3],
    /// `previous_position`: the pose `position_at` starts from.
    pub previous: [f64; 3],
    /// `position`: the pose `position_at` reaches at partial tick 1.
    pub position: [f64; 3],
    pub partial: f32,
}

impl Game<'_> {
    pub(super) fn orb_geometry<'a>(
        &self,
        camera: glam::DVec3,
        orbs: impl Iterator<Item = OrbFrame<'a>>,
        orb_view: Option<&horizon_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
    ) {
        let draw = self.orb_drawer(camera, orb_view);
        for frame in orbs {
            draw(frame, out);
        }
    }

    pub(super) fn orb_drawer<'a>(
        &'a self,
        camera: glam::DVec3,
        orb_view: Option<&'a horizon_client::gfx::JoinedFrusta>,
    ) -> impl Fn(OrbFrame<'_>, &mut Vec<Vertex>) + 'a {
        let mod_renderer = super::native_entity_renderers::experience_orb_renderer();
        let sprite = self
            .gui
            .atlas
            .sprites
            .get("entity/experience/experience_orb")
            .copied();
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        let forward = glam::Vec3::new(
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        );
        let right = forward.cross(glam::Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        move |frame, out| {
            let OrbFrame {
                orb: o,
                at,
                previous,
                position,
                partial,
            } = frame;
            if mod_renderer.is_none() && sprite.is_none() {
                return;
            }
            let p = glam::DVec3::new(at[0], at[1] + 0.1, at[2]) - camera;
            let c = p.as_vec3();
            if orb_view.is_some_and(|view| {
                forward.dot(c) < 0.0 && !super::entity_culling::orb_in_view(view, c)
            }) {
                return;
            }
            // `ExperienceOrbRenderer.getBlockLightLevel` (the block light
            // plus 7, clamped) at the block the orb's eye is in.
            let block = [
                o.position.x.floor() as i32,
                o.light_probe_y().floor() as i32,
                o.position.z.floor() as i32,
            ];
            let light = self.world.light(block[0], block[1], block[2]);
            let packed = o.render_light(i32::from(light));
            if let Some(resolved) = mod_renderer.as_ref() {
                let start = out.len();
                let mut entity: mod_api::EntityRenderState =
                    mod_api::__private::built::EntityRenderState {
                        id: o.id,
                        partial,
                        age: o.ticks as f32 + partial,
                        yaw: o.rotation[0],
                        pitch: o.rotation[1],
                        living: None,
                        item: None,
                        values: Default::default(),
                    }
                    .into();
                if let Some(entity_ref) = self.entity(o.id) {
                    super::native_entity_render_state_modifiers::apply(
                        self,
                        entity_ref,
                        "minecraft:experience_orb",
                        &mut entity,
                    );
                }
                let feet = glam::DVec3::new(at[0], at[1], at[2]) - camera;
                // An orb stores no previous rotation: its transform repeats the current one.
                let transform = mod_api::EntityTransform::new(position, previous, o.rotation, None);
                if self.mod_entity_renderer_geometry(
                    resolved, &entity, transform, feet, block, packed, out,
                ) {
                    if out.len() > start {
                        self.mark_entity_material(start, "minecraft:experience_orb", false);
                        self.lit_entity(start..out.len());
                    }
                    return;
                }
            }
            let Some(r) = sprite else {
                return;
            };
            let icon = o.icon();
            let (du, dv) = ((r.u1 - r.u0) / 4.0, (r.v1 - r.v0) / 4.0);
            let (u0, v0) = (r.u0 + (icon % 4) as f32 * du, r.v0 + (icon / 4) as f32 * dv);
            let t = (o.age as f32 + partial) / 2.0;
            let red = ((t.sin() + 1.0) * 0.5 * 255.0) as u32;
            let blue = (((t + 4.188_79).sin() + 1.0) * 0.1 * 255.0) as u32;
            let color = 0x8000_0000 | blue << 16 | 255 << 8 | red;
            // `ExperienceOrbRenderer.submit`: the quad runs from
            // (-0.5, -0.25) to (0.5, 0.75) and is scaled by 0.3, so the
            // sprite hangs a quarter of its height below the orb's centre.
            let s = horizon_client::entities::ORB_QUAD_SCALE;
            for (k, uv) in horizon_client::entities::ORB_QUAD.iter().zip([
                [u0, v0 + dv],
                [u0 + du, v0 + dv],
                [u0 + du, v0],
                [u0, v0],
            ]) {
                let v = c + right * (k[0] * s) + up * (k[1] * s);
                out.push(Vertex {
                    normal: [0; 4],
                    pos: v.to_array(),
                    uv,
                    // ExperienceOrbRenderer: `RenderTypes.entityTranslucent`; in HDR
                    // output the orbs shine (entity.wgsl hdr_entity_mark).
                    layer: horizon_client::gfx::OIT_ENTITY
                        | u32::from(horizon_client::mesher::VERY_BRIGHT) << 16,
                    color,
                    light: packed,

                    glint_uv: [0.0, 0.0],
                });
            }
            // Each orb is a run of its own: the group's mark reaches only the first.
            self.mark_entity_material(out.len() - 4, "minecraft:experience_orb", false);
            self.lit_entity(out.len() - 4..out.len());
        }
    }
}
