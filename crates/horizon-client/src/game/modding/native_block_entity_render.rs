//! The world pass around a vanilla block entity renderer. Parts are looked up
//! by block once per registry. A draw borrows the client, never a world writer.

use super::{
    Game,
    native_block_entity_draw::{BlockEntityDraw, place_turning},
};
use glam::{DVec3, Mat4};
use horizon_client::{
    block_entity_render::{Submission, diffuse_lights, vertex_light},
    breaking::CrackSprite,
    fast_hash::FxHashMap,
    mesher::Vertex,
};
use horizon_world::registry::BlockStateId;
use mod_api::{
    __private::{block_entity_listens, has_part_hook},
    HookId,
};
use std::{cell::RefCell, sync::Arc};

const PRE: u8 = 1;
const POST: u8 = 2;

pub(super) struct WorldDraws<'a, 'g> {
    game: &'a Game<'g>,
    states: &'a Arc<[u8]>,
    camera: DVec3,
    partial: f32,
    // Wait for this frame's submit before drawing a watched crack overlay.
    // In particular, a culled or canceled chest must not leave a floating lid.
    pending_cracks: RefCell<Vec<[i32; 3]>>,
}

impl<'g> Game<'g> {
    /// Nothing allocated, and no per-state lookup, until a part subscribes.
    pub(super) fn world_block_draws(
        &self,
        camera: DVec3,
        partial: f32,
        cracks: &[([i32; 3], CrackSprite)],
    ) -> Option<WorldDraws<'_, 'g>> {
        let states = self
            .mod_block_draws
            .get_or_init(|| {
                if !has_part_hook(HookId::RenderBlockEntityPre)
                    && !has_part_hook(HookId::RenderBlockEntityPost)
                {
                    return None;
                }
                let mut blocks = FxHashMap::default();
                let states: Arc<[u8]> = self
                    .res
                    .facts()
                    .states
                    .iter()
                    .map(|state| {
                        let name = &*state.name;
                        if !state.block_entity || !name.starts_with("minecraft:") {
                            return 0;
                        }
                        *blocks.entry(name).or_insert_with(|| {
                            let pre = block_entity_listens(HookId::RenderBlockEntityPre, name);
                            let post = block_entity_listens(HookId::RenderBlockEntityPost, name);
                            (u8::from(pre) * PRE) | (u8::from(post) * POST)
                        })
                    })
                    .collect();
                states.iter().any(|&value| value != 0).then_some(states)
            })
            .as_ref()?;
        let pending_cracks = cracks
            .iter()
            .filter_map(|&(pos, _)| {
                let state = self.world.block(pos[0], pos[1], pos[2]);
                states
                    .get(state.0 as usize)
                    .is_some_and(|&mask| mask != 0)
                    .then_some(pos)
            })
            .collect();
        Some(WorldDraws {
            game: self,
            states,
            camera,
            partial,
            pending_cracks: RefCell::new(pending_cracks),
        })
    }

    /// Standalone block entity renderers have no terrain mesh to tell them
    /// that a forgotten remote column is waiting for its replacement.
    pub(super) fn block_entity_column_lit(&self, x: i32, z: i32) -> bool {
        self.remote.is_none() || self.streaming.is_lit(x >> 4, z >> 4)
    }

    /// The separate renderers (items in a vault, on a campfire or on a shelf,
    /// for example) call here at their own submission boundary.
    pub(super) fn draw_block_entity_at(
        &self,
        pos: [i32; 3],
        camera: DVec3,
        partial: f32,
        out: &mut Vec<Vertex>,
        stock: impl FnOnce(&mut Vec<Vertex>),
    ) {
        if !self.block_entity_column_lit(pos[0], pos[2]) {
            return;
        }
        let Some(draws) = self.world_block_draws(camera, partial, &[]) else {
            stock(out);
            return;
        };
        let state = self.world.block(pos[0], pos[1], pos[2]);
        draws.draw(pos, state, out, stock);
    }
}

impl WorldDraws<'_, '_> {
    pub(super) fn draw(
        &self,
        pos: [i32; 3],
        state: BlockStateId,
        out: &mut Vec<Vertex>,
        stock: impl FnOnce(&mut Vec<Vertex>),
    ) {
        let mask = self
            .states
            .get(state.0 as usize)
            .copied()
            .unwrap_or_default();
        if mask == 0 {
            stock(out);
            return;
        }
        let game = self.game;
        let block = &*game.res.facts().get(state).name;
        let entity = game
            .native_client_level()
            .filter(|_| game.world.ghost_at(pos).is_none())
            .and_then(|level| game.block_entity(level, pos));
        let origin = (DVec3::from_array(pos.map(f64::from)) - self.camera).as_vec3();
        let light = vertex_light(game.world.light(pos[0], pos[1], pos[2]));
        let frame = |out: &mut Vec<Vertex>| {
            BlockEntityDraw::posed(
                self.partial,
                game.world.game_time,
                light,
                pos,
                Mat4::IDENTITY,
                diffuse_lights(game.nether_lighting()),
                std::mem::take(out),
            )
            .animated(game.animation_time())
        };
        // Spin pivots are in block coordinates. Move only this phase's vertices
        // to the camera, leaving prior submissions and stock geometry alone.
        let finish = |draw: BlockEntityDraw, start: usize| {
            let time = draw.animation();
            let (mut vertices, mut spins) = draw.into_turning();
            let start = start.min(vertices.len());
            if spins.is_empty() {
                for vertex in &mut vertices[start..] {
                    vertex.pos = (glam::Vec3::from_array(vertex.pos) + origin).to_array();
                }
            } else {
                for (at, _) in &mut spins {
                    *at = at.saturating_sub(start);
                }
                let local = vertices.split_off(start);
                place_turning(&local, &spins, time, origin, &mut vertices);
            }
            vertices
        };
        if mask & PRE != 0 {
            let start = out.len();
            let mut draw = frame(out);
            let mut canceled = false;
            game.native_render_block_entity_pre(
                block,
                pos,
                state,
                entity,
                &mut draw,
                &mut canceled,
            );
            *out = finish(draw, start);
            if canceled {
                return;
            }
        }
        stock(out);
        self.pending_cracks.borrow_mut().retain(|p| *p != pos);
        if mask & POST != 0 {
            let start = out.len();
            let mut draw = frame(out);
            game.native_render_block_entity_post(block, pos, state, entity, &mut draw);
            *out = finish(draw, start);
        }
    }
}

impl Submission for WorldDraws<'_, '_> {
    fn states(&self) -> &Arc<[u8]> {
        self.states
    }

    fn draws_crack(&self, pos: [i32; 3]) -> bool {
        !self.pending_cracks.borrow().contains(&pos)
    }

    fn submit(
        &self,
        pos: [i32; 3],
        state: u32,
        out: &mut Vec<Vertex>,
        stock: &dyn Fn(&mut Vec<Vertex>),
    ) {
        self.draw(pos, BlockStateId(state), out, stock);
    }
}
