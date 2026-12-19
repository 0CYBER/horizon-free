//! `TntRenderer`: the block centred on the entity, swelling over the last 10 ticks
//! and flashing white every 5 ticks, or a mod's registered `minecraft:tnt` renderer
//! (`register_entity_renderers`) when present.
use super::Game;
use super::tnt::PrimedTnt;
use horizon_client::mesher::Vertex;
use horizon_core::position::BlockPos;

impl Game<'_> {
    /// `TntRenderer`: the block centred on the entity, swelling over the last
    /// 10 ticks and flashing white every 5 ticks.
    #[cfg(test)]
    pub(super) fn tnt_geometry(&self, camera: glam::DVec3, alpha: f64, out: &mut Vec<Vertex>) {
        if self.tnts.is_empty() {
            return;
        }
        let mut draw = self.tnt_drawer(camera, alpha);
        for t in &self.tnts {
            draw(t, out);
        }
    }

    pub(super) fn tnt_drawer(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&PrimedTnt, &mut Vec<Vertex>) + '_ {
        let mut fallback = None;
        let load_sprites = || {
            let state = self.pack.assets.registry.default_state("minecraft:tnt")?;
            let models = self
                .pack
                .render
                .model_catalog
                .collect(state, BlockPos::new(0, 0, 0))
                .ok()?;
            let mut sprites = [None; 6];
            for face in models.iter().flat_map(|(_, m)| m.faces.iter()) {
                use horizon_assets::model::Direction as D;
                let index = match face.quad.facing {
                    D::Up => 0,
                    D::Down => 1,
                    D::North => 2,
                    D::South => 3,
                    D::West => 4,
                    D::East => 5,
                };
                if sprites[index].is_none() {
                    sprites[index] = self
                        .pack
                        .layer_names
                        .get(&face.layer)
                        .and_then(|name| self.gui.atlas.sprites.get(name).copied());
                }
            }
            Some(sprites)
        };
        let mod_renderer = super::native_entity_renderers::tnt_renderer();
        let range = super::entity_culling::default_range(
            glam::DVec3::splat(PrimedTnt::SIZE),
            self.view_scale(),
        );
        move |t, out| {
            // LevelExtractor: the camera entity is not drawn from its own eyes.
            if self.hides_as_camera(t.id) {
                return;
            }
            // EntityRenderer.shouldRender.
            let Some(sight) = self.standing_entity_sight(
                camera,
                super::entity_culling::at(t.previous),
                super::entity_culling::at(t.position),
                alpha,
                PrimedTnt::SIZE,
                PrimedTnt::SIZE,
                range,
                0.0,
            ) else {
                return;
            };
            let start = out.len();
            self.mark_motion(start, Self::MOTION_OBJECT | u64::from(t.id));
            let block = [
                t.position.x.floor() as i32,
                (t.position.y + 0.5).floor() as i32,
                t.position.z.floor() as i32,
            ];
            let light = self.world.light(block[0], block[1], block[2]);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let feet = glam::DVec3::new(
                t.previous.x + (t.position.x - t.previous.x) * alpha,
                t.previous.y + (t.position.y - t.previous.y) * alpha,
                t.previous.z + (t.position.z - t.previous.z) * alpha,
            ) - camera;
            if let Some(resolved) = mod_renderer.as_ref() {
                let partial = alpha as f32;
                let mut entity: mod_api::EntityRenderState =
                    mod_api::__private::built::EntityRenderState {
                        id: t.id,
                        partial,
                        age: t.ticks as f32 + partial,
                        yaw: t.rotation[0],
                        pitch: t.rotation[1],
                        living: None,
                        item: None,
                        values: Default::default(),
                    }
                    .into();
                if let Some(entity_ref) = self.entity(t.id) {
                    super::native_entity_render_state_modifiers::apply(
                        self,
                        entity_ref,
                        "minecraft:tnt",
                        &mut entity,
                    );
                }
                // Primed TNT stores no previous rotation: its transform repeats the current one.
                let transform = mod_api::EntityTransform::new(
                    [t.position.x, t.position.y, t.position.z],
                    [t.previous.x, t.previous.y, t.previous.z],
                    t.rotation,
                    None,
                );
                if self.mod_entity_renderer_geometry(
                    resolved, &entity, transform, feet, block, packed, out,
                ) {
                    if !sight.camera {
                        self.ray_only(out, start);
                    }
                    return;
                }
            }
            let Some(sprites) = *fallback.get_or_insert_with(load_sprites) else {
                return;
            };
            let fuse = t.fuse as f32 - alpha as f32 + 1.0;
            let scale = if fuse < 10.0 {
                let g = (1.0 - fuse / 10.0).clamp(0.0, 1.0);
                1.0 + g * g * g * g * 0.3
            } else {
                1.0
            };
            let lit = fuse >= 0.0 && (fuse / 5.0) as i32 % 2 == 0;
            let o = (feet + glam::DVec3::new(0.0, 0.5, 0.0)).as_vec3();
            let v = |x: f32, y: f32, z: f32| o + glam::Vec3::new(x - 0.5, y - 0.5, z - 0.5) * scale;
            let faces = [
                (
                    [v(0., 1., 1.), v(1., 1., 1.), v(1., 1., 0.), v(0., 1., 0.)],
                    1.0,
                ),
                (
                    [v(0., 0., 0.), v(1., 0., 0.), v(1., 0., 1.), v(0., 0., 1.)],
                    0.5,
                ),
                (
                    [v(1., 0., 0.), v(0., 0., 0.), v(0., 1., 0.), v(1., 1., 0.)],
                    0.8,
                ),
                (
                    [v(0., 0., 1.), v(1., 0., 1.), v(1., 1., 1.), v(0., 1., 1.)],
                    0.8,
                ),
                (
                    [v(0., 0., 0.), v(0., 0., 1.), v(0., 1., 1.), v(0., 1., 0.)],
                    0.6,
                ),
                (
                    [v(1., 0., 1.), v(1., 0., 0.), v(1., 1., 0.), v(1., 1., 1.)],
                    0.6,
                ),
            ];
            for ((corners, shade), sprite) in faces.into_iter().zip(sprites) {
                let Some(r) = sprite else { continue };
                let c = (255.0 * shade) as u32;
                let color = 0xFF00_0000 | c << 16 | c << 8 | c;
                for (p, uv) in
                    corners
                        .iter()
                        .zip([[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]])
                {
                    // Overlay 5: OverlayTexture white flash.
                    out.push(Vertex {
                        normal: [0; 4],
                        pos: p.to_array(),
                        uv,
                        layer: if lit { 5 } else { 0 },
                        color,
                        light: packed,

                        glint_uv: [0.0, 0.0],
                    });
                }
            }
            if !sight.camera {
                self.ray_only(out, start);
            }
        }
    }
}
