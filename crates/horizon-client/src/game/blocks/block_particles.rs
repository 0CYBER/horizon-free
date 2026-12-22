//! Block particles: the sprite and tint of a block's faces and particle material, honey slides,
//! and the burst a destroyed block leaves (`ClientLevel.addDestroyBlockEffect`).
use super::*;

impl Game<'_> {
    /// `HoneyBlock.showSlideParticles` (entity event 53): five honey block
    /// particles at the entity.
    pub(super) fn honey_slide_particles(&mut self, at: [f64; 3]) {
        self.honey_entity_particles(at, 53);
    }

    /// `HoneyBlock.showParticles`: the crumb count of entity event 53 or 54.
    pub(super) fn honey_entity_particles(&mut self, at: [f64; 3], event: i8) {
        use horizon_client::particles::{ParticleOptions, ParticleType};
        let Some(count) = horizon_client::landing::honey_particle_count(event) else {
            return;
        };
        let Some(honey) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:honey_block")
        else {
            return;
        };
        let block = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        if let Some((sprite, tint)) = self.particle_sprite(honey, block) {
            for _ in 0..count {
                self.particles.add(
                    &ParticleOptions::block(ParticleType::Block, sprite.clone(), tint),
                    at,
                    [0.0; 3],
                );
            }
        }
    }

    /// `BlockStateModelSet.getParticleMaterial`: the sprite of the model's
    /// `particle` texture, else its first face (entity-rendered blocks may
    /// have a particle texture without faces, and faces without one).
    pub(super) fn block_particle_sprite(
        pack: &PackResources,
        state: BlockStateId,
    ) -> Option<String> {
        let layer = Self::block_particle_layer(pack, state)?;
        pack.layer_names.get(&layer).cloned()
    }

    pub(super) fn block_particle_layer(pack: &PackResources, state: BlockStateId) -> Option<u32> {
        let catalog = &pack.render.model_catalog;
        catalog.particle(state).or_else(|| {
            let models = catalog
                .collect(state, horizon_core::position::BlockPos::new(0, 0, 0))
                .ok()?;
            models
                .iter()
                .flat_map(|(_, m)| m.faces.iter())
                .next()
                .map(|f| f.layer)
        })
    }

    /// `Hud.extractPortalOverlay`: the particle sprite of the nether
    /// portal's default state (`BlockStateModelSet.getParticleMaterial`),
    /// so a pack's portal particle texture replaces the vanilla one. The
    /// vanilla sprite when the pack has no portal model.
    pub(super) fn portal_particle_sprite(&self) -> String {
        self.pack
            .assets
            .registry
            .default_state("minecraft:nether_portal")
            .and_then(|state| Self::block_particle_sprite(&self.pack, state))
            .unwrap_or_else(|| "block/nether_portal".to_owned())
    }

    pub(super) fn particle_shape(&self, pos: [i32; 3], state: BlockStateId) -> Vec<[f64; 6]> {
        let f = self.res.facts().get(state);
        let offset = if f.outline_offset {
            self.pack
                .context
                .tables
                .offset(state, pos[0], pos[2])
                .unwrap_or([0.0; 3])
        } else {
            [0.0; 3]
        };
        f.outline
            .iter()
            .map(|b| std::array::from_fn(|i| b[i] + offset[i % 3]))
            .collect()
    }

    /// ClientLevel.addDestroyBlockEffect: a burst per outline box, unless the
    /// block spawns no terrain particles (`BlockBehaviour.Properties.noTerrainParticles`).
    pub(super) fn destroy_particles(&mut self, pos: [i32; 3], state: BlockStateId) {
        if self.settings.extras.hide_block_particles
            || !self.res.facts().get(state).spawn_terrain_particles
        {
            return;
        }
        let Some((sprite, tint)) = self.debris_material(state, pos, None) else {
            return;
        };
        let boxes = self.particle_shape(pos, state);
        horizon_client::particles::destroy_positions(pos, &boxes, |p, v| {
            let particle = Particle::terrain(self.particles.random(), p, v, sprite.clone(), tint);
            self.particles.push(particle);
        });
    }
}

impl Game<'_> {
    /// ClientLevel.addBreakingParticles, behind `addBreakingBlockEffects`'
    /// guard: one crumb on the face being mined, for a visible render shape
    /// that spawns terrain particles.
    pub(super) fn crack_particle(&mut self, pos: [i32; 3], face: [i32; 3], state: BlockStateId) {
        if self.settings.extras.hide_block_particles {
            return;
        }
        let facts = self.res.facts().get(state);
        if facts.render_shape == horizon_client::blocks::RenderShape::Invisible
            || !facts.spawn_terrain_particles
        {
            return;
        }
        let Some((sprite, tint)) = self.debris_material(state, pos, Some(face)) else {
            return;
        };
        let boxes = self.particle_shape(pos, state);
        // Keep client effects separate from the authoritative world RNG.
        let r = self.particles.random();
        let Some(p) = horizon_client::particles::breaking_position(r, pos, face, &boxes) else {
            return;
        };
        let mut particle = Particle::terrain(r, p, [0.0; 3], sprite, tint);
        particle.set_power(0.2);
        particle.scale(0.6);
        self.particles.push(particle);
    }

    /// `TerrainParticle` at `pos`: the model's particle sprite and tint source
    /// 0's `colorAsTerrainParticle` (white when the block has none).
    pub(super) fn particle_sprite(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
    ) -> Option<(String, u32)> {
        let sprite = Self::block_particle_sprite(&self.pack, state)?;
        let chunks = &self.world.chunks;
        let (cx, cz) = (pos[0] >> 4, pos[2] >> 4);
        let region: [[Option<&horizon_client::chunk::Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| {
                chunks
                    .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                    .map(|c| &**c)
            })
        });
        let tint = self
            .pack
            .context
            .tables
            .terrain_particle_tint(
                state,
                pos,
                &region,
                world_biomes!(self),
                self.streaming.biome_zoom,
                self.streaming.biome_blend,
                self.streaming.nether_shading,
            )
            .unwrap_or(0xFFFFFF);
        Some((sprite, tint))
    }
    /// `BlockTransformer.TransformParticle.send`: its level event.
    pub(super) fn transform_particle(&mut self, particle: &str, pos: [i32; 3]) {
        let source = self
            .lan_acting_uuid
            .map(horizon_world::level::LevelEventPlayer);
        match particle {
            "scrape" => self.level_event_from(source, 3005, pos, 0),
            "wax_on" => self.level_event_from(source, 3003, pos, 0),
            "wax_off" => self.level_event_from(source, 3004, pos, 0),
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "tests/block_particles_tests.rs"]
mod block_particles_tests;

impl Game<'_> {
    /// The block's first up face (or any face) and its fixed tint, for block
    /// models drawn as entities (falling blocks, carried blocks).
    pub(super) fn falling_block_face_sprite(&self, state: BlockStateId) -> Option<(String, u32)> {
        let pack = &self.pack;
        let models = pack
            .render
            .model_catalog
            .collect(state, horizon_core::position::BlockPos::new(0, 0, 0))
            .ok()?;
        let face = models
            .iter()
            .flat_map(|(_, m)| m.faces.iter())
            .find(|f| f.quad.facing == horizon_assets::model::Direction::Up)
            .or_else(|| models.iter().flat_map(|(_, m)| m.faces.iter()).next())?;
        let name = pack.layer_names.get(&face.layer)?.clone();
        let tint = if face.quad.tint_index >= 0 {
            let n = &self.res.facts().get(state).name;
            if n.contains("leaves") || n.contains("vine") {
                0x48B518
            } else {
                0x91BD59
            }
        } else {
            0xFFFFFF
        };
        Some((name, tint))
    }
}

#[cfg(test)]
mod tests {
    /// `Hud.extractPortalOverlay`'s sprite is the portal model's particle
    /// layer: the vanilla pack's `block/nether_portal`, and a pack's
    /// replacement under the same layer when the pack renames it.
    #[test]
    #[ignore = "daily"]
    fn portal_particle_sprite_follows_the_pack_layer() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            assert_eq!(game.portal_particle_sprite(), "block/nether_portal");
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:nether_portal")
                .unwrap();
            // The layer the helper resolves through: the model's particle
            // texture, else its first face's.
            let catalog = &game.pack.render.model_catalog;
            let layer = catalog
                .particle(state)
                .or_else(|| {
                    let models = catalog
                        .collect(state, horizon_core::position::BlockPos::new(0, 0, 0))
                        .ok()?;
                    models
                        .iter()
                        .flat_map(|(_, m)| m.faces.iter())
                        .next()
                        .map(|f| f.layer)
                })
                .unwrap();
            std::sync::Arc::make_mut(&mut game.pack.layer_names)
                .insert(layer, "block/custom_portal".to_owned());
            assert_eq!(game.portal_particle_sprite(), "block/custom_portal");
        });
    }
}
