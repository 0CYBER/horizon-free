use super::*;
use crate::game::api_values::block_state::block_listens;
use horizon_core::{geometry::Direction, position::BlockPos};

impl Game<'_> {
    /// Resolve the material once for the whole effect, before drawing any particle randoms.
    pub(in crate::game) fn debris_material(
        &mut self,
        state: BlockStateId,
        at: [i32; 3],
        face: Option<[i32; 3]>,
    ) -> Option<(String, u32)> {
        let mut material = Some(self.particle_sprite(state, at)?);
        let hook = if face.is_some() {
            mod_api::HookId::AddHitEffects
        } else {
            mod_api::HookId::AddDestroyEffects
        };
        if !self.native_window() || !block_listens(hook, state) {
            return material;
        }
        let pos = BlockPos::new(at[0], at[1], at[2]);
        if let Some(normal) = face {
            let Some(face) = Direction::ALL.into_iter().find(|d| d.normal() == normal) else {
                return material;
            };
            self.native_add_hit_effects(super::fire::AddHitEffectsCall {
                state,
                pos,
                face,
                material: &mut material,
            });
        } else {
            self.native_add_destroy_effects(super::fire::AddDestroyEffectsCall {
                state,
                pos,
                material: &mut material,
            });
        }
        // Don't copy an unresolvable sprite into every crumb of a burst.
        if let Some((sprite, _)) = &material
            && !self.gui.atlas.sprites.contains_key(sprite)
        {
            return self.particle_sprite(state, at);
        }
        material
    }

    pub(in crate::game) fn native_add_hit_effects(
        &mut self,
        call: super::fire::AddHitEffectsCall<'_>,
    ) {
        self.fire_add_hit_effects(call);
    }

    pub(in crate::game) fn native_add_destroy_effects(
        &mut self,
        call: super::fire::AddDestroyEffectsCall<'_>,
    ) {
        self.fire_add_destroy_effects(call);
    }
}
