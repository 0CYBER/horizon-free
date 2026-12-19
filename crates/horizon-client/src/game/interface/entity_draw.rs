//! `LevelExtractor.extractVisibleEntities` walks `ClientLevel.entitiesForRendering`
//! (the linked `EntityLookup`); `LevelRenderer.submitEntities` consumes that order
//! before block entities. This is submission order, not a sort of the GPU batches.

use super::{Game, Vertex, frames};
use horizon_client::join_seq::{JoinSeq, Joined};

#[derive(Default)]
pub(super) struct Scratch {
    boat: String,
    painting: String,
    cushion: String,
    layers: Vec<horizon_client::item_render::LayerRender>,
    frames: frames::FrameScratch,
}

/// One cursor per typed list. Prepare its textures, view data and caches once,
/// only if populated. Each call consumes a whole prefix through `until`, returning
/// the first unconsumed stamp. No bound just reads the initial head.
fn family<'a, T: Joined, F: FnMut(&'a T, &mut Vec<Vertex>)>(
    rows: &'a [T],
    prepare: impl FnOnce() -> F,
) -> impl FnMut(Option<JoinSeq>, &mut Vec<Vertex>) -> JoinSeq {
    family_with_state(
        rows,
        || (),
        || {
            let mut draw = prepare();
            move |entity, out, _: &mut ()| draw(entity, out)
        },
    )
}

/// Keep batch readers only while their family owns the stream. Between runs
/// other renderers must be able to populate the same display-context cache.
fn family_with_state<'a, T: Joined, S, F: FnMut(&'a T, &mut Vec<Vertex>, &mut S)>(
    mut rows: &'a [T],
    open: impl Fn() -> S,
    prepare: impl FnOnce() -> F,
) -> impl FnMut(Option<JoinSeq>, &mut Vec<Vertex>) -> JoinSeq {
    let mut draw = (!rows.is_empty()).then(prepare);
    move |until: Option<JoinSeq>, out| {
        let Some(until) = until else {
            return rows.first().map_or(JoinSeq::MAX, Joined::join_seq);
        };
        if let Some(draw) = &mut draw {
            let mut state = open();
            while let Some((entity, rest)) = rows.split_first() {
                let join = entity.join_seq();
                if join > until {
                    return join;
                }
                draw(entity, out, &mut state);
                rows = rest;
            }
        }
        JoinSeq::MAX
    }
}

type Run<'a> = dyn FnMut(Option<JoinSeq>, &mut Vec<Vertex>) -> JoinSeq + 'a;

impl Game<'_> {
    /// A stack-only merge as in `entity::merge_in_join_order`, but with the
    /// rendering lists (including client-only bodies) and one dispatch per
    /// contiguous run, not per entity. Drop empty cursors from the scan.
    fn submit_runs<const N: usize>(&self, mut runs: [&mut Run<'_>; N], out: &mut Vec<Vertex>) {
        let mut heads = [JoinSeq::MAX; N];
        let mut active = 0;
        for i in 0..N {
            let head = runs[i](None, out);
            if head != JoinSeq::MAX {
                heads[active] = head;
                runs.swap(active, i);
                active += 1;
            }
        }
        while active != 0 {
            let mut first = 0;
            let mut second = JoinSeq::MAX;
            for i in 1..active {
                if heads[i] < heads[first] {
                    second = heads[first];
                    first = i;
                } else {
                    second = second.min(heads[i]);
                }
            }
            heads[first] = runs[first](Some(second), out);
            self.mark_motion(out.len(), 0);
            if heads[first] == JoinSeq::MAX {
                active -= 1;
                heads.swap(first, active);
                runs.swap(first, active);
            }
        }
    }

    pub(super) fn mark_object_motion(&self, start: usize, id: u32) {
        self.mark_motion(
            start,
            if id == 0 {
                0
            } else {
                Self::MOTION_OBJECT | u64::from(id)
            },
        );
    }

    pub(super) fn joined_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        view: Option<&horizon_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) {
        let mut scratch = std::mem::take(&mut self.entity_draw);
        if !self.item_frames.is_empty() {
            self.framed_maps(camera, &mut scratch.frames);
        }
        {
            // Mob setup also resets the visible counter on frames with no mobs.
            let mobs = self.mob_geometry(camera, alpha);
            let bobber = std::cell::LazyCell::new(|| self.fishing_geometry(camera, alpha));
            self.submit_runs(
                [
                    &mut family(&self.mobs, || mobs),
                    &mut family(self.player_model.as_slice(), || {
                        |_, out| self.own_geometry(camera, view, out)
                    }),
                    &mut family(&self.creatures.projectiles, || {
                        self.projectile_drawer(camera, alpha)
                    }),
                    &mut family_with_state(
                        &self.dropped,
                        || {
                            self.pack.item_renderer.static_cache_for(
                                horizon_assets::item_model::DisplayContext::Ground,
                            )
                        },
                        || self.dropped_item_geometry(camera, alpha, &mut scratch.layers),
                    ),
                    &mut family(&self.orbs, || {
                        let game = &*self;
                        let draw = game.orb_drawer(camera, view);
                        move |o, out| {
                            game.mark_entity(out.len(), "minecraft:experience_orb");
                            let at = [
                                o.previous.x + (o.position.x - o.previous.x) * alpha,
                                o.previous.y + (o.position.y - o.previous.y) * alpha,
                                o.previous.z + (o.position.z - o.previous.z) * alpha,
                            ];
                            draw(
                                crate::game::orb_draw::OrbFrame {
                                    orb: o,
                                    at,
                                    previous: [o.previous.x, o.previous.y, o.previous.z],
                                    position: [o.position.x, o.position.y, o.position.z],
                                    partial: alpha as f32,
                                },
                                out,
                            );
                        }
                    }),
                    &mut family(&self.falling, || self.falling_drawer(camera, alpha)),
                    &mut family(&self.tnts, || {
                        self.lit("minecraft:tnt", self.tnt_drawer(camera, alpha))
                    }),
                    &mut family(&self.paintings, || {
                        self.lit(
                            "minecraft:painting",
                            self.painting_geometry(camera, &mut scratch.painting),
                        )
                    }),
                    &mut family(&self.item_frames, || {
                        self.frame_geometry(camera, &mut scratch.frames)
                    }),
                    &mut family(&self.armor_stands, || {
                        self.lit(
                            "minecraft:armor_stand",
                            self.armor_stand_geometry(camera, alpha),
                        )
                    }),
                    &mut family(&self.cushions, || {
                        self.lit(
                            "minecraft:cushion",
                            self.cushion_geometry(camera, &mut scratch.cushion),
                        )
                    }),
                    &mut family(&self.boats, || {
                        self.boat_geometry(camera, alpha, &mut scratch.boat)
                    }),
                    &mut family(&self.carts, || self.cart_geometry(camera, alpha)),
                    &mut family(self.hook.as_slice(), || {
                        self.lit("minecraft:fishing_bobber", |_, out| bobber(None, out))
                    }),
                    &mut family(&self.remote_hooks, || {
                        self.lit("minecraft:fishing_bobber", |h, out| bobber(Some(h), out))
                    }),
                    &mut family(&self.tridents, || self.trident_geometry(camera, alpha)),
                    &mut family(&self.rockets, || self.rocket_geometry(camera, alpha)),
                    &mut family(&self.potions.thrown, || {
                        self.thrown_potion_geometry(camera, alpha)
                    }),
                    &mut family(&self.fangs.list, || {
                        self.lit("minecraft:evoker_fangs", self.fangs_geometry(camera, alpha))
                    }),
                    &mut family(&self.ominous_spawners, || {
                        self.ominous_item_spawner_geometry(camera, alpha)
                    }),
                    &mut family(self.dragon.iter().as_slice(), || {
                        |d, out| {
                            self.mark_entity(out.len(), "minecraft:ender_dragon");
                            self.mark_object_motion(out.len(), d.id);
                            self.dragon_geometry(d, camera, alpha, out, additive);
                        }
                    }),
                    &mut family(&self.crystals, || self.end_crystal_geometry(camera)),
                    &mut family(&self.end.eyes, || self.eye_geometry(camera)),
                ],
                out,
            );
        }
        self.entity_draw = scratch;
    }

    fn own_geometry(
        &self,
        camera: glam::DVec3,
        fire_view: Option<&horizon_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
    ) {
        let player_alpha = self.own_player_alpha();
        let first_person = self.first_person_body(player_alpha as f32);
        // Without opt-in, a first-person player only goes into the pack's shadow pass.
        let shadow_only = first_person.is_none() && !self.own_body_in_view();
        self.mark_player(out.len(), shadow_only);
        let player_start = out.len();
        self.mark_motion(player_start, Self::MOTION_OWN_PLAYER);
        self.player_model_geometry(camera, player_alpha, first_person.as_ref(), out);
        self.own_player_flame_geometry(camera, self.fire_yaw(), fire_view, out);
        // A native pack's shadow pass alone gets the first-person model (no per-entity draws).
        if self.pack_ids.is_none() && shadow_only {
            self.shadow_only_vertices
                .borrow_mut()
                .extend(out.drain(player_start..));
        }
        self.lit_entity(player_start..out.len());
    }

    pub(super) fn fire_yaw(&self) -> f32 {
        if self.camera_type == horizon_client::camera::CameraType::ThirdPersonFront {
            self.yaw + 180.0
        } else {
            self.yaw
        }
    }

    fn falling_drawer(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl Fn(&super::FallingBlock, &mut Vec<Vertex>) + '_ {
        // Packs can move vertices or draw another view; otherwise only depth
        // planes are used, which TAA's X/Y projection jitter cannot change.
        let falling_view = self
            .view_frustum
            .as_ref()
            .filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
        let tables = &self.pack.context.tables;
        let falling_forward = self.camera_orientation() * -glam::Vec3::Z;
        move |f, out| {
            let p = f.model_origin(alpha, |state, x, z| tables.offset(state, x, z)) - camera;
            let o = p.as_vec3();
            // Only rear-origin models pay for the envelope/depth check. The
            // full posed-camera test still decides rejection, including models
            // whose origin is behind but whose geometry reaches into view.
            if falling_forward.dot(o) < 0.0
                && falling_view.is_some_and(|view| {
                    self.pack
                        .render
                        .model_catalog
                        .render_bounds(f.state)
                        .is_some_and(|[lo, hi]| {
                            let lo = glam::Vec3::from_array(lo) + o;
                            let hi = glam::Vec3::from_array(hi) + o;
                            let magnitude = o
                                .abs()
                                .max_element()
                                .max(lo.abs().max_element())
                                .max(hi.abs().max_element());
                            let padding =
                                glam::Vec3::splat(1.0e-4 + magnitude * f32::EPSILON * 4.0);
                            !view.intersects_depth(lo - padding, hi + padding)
                        })
                })
            {
                return;
            }
            // `FallingBlockEntity.blockPosition()`: the cell its feet are in.
            let (x, y, z) = (
                f.position.x.floor() as i32,
                f.position.y.floor() as i32,
                f.position.z.floor() as i32,
            );
            if !super::falling_block_visible(f.state, self.world.block(x, y, z)) {
                return;
            }
            let Some((_, tint)) = self.falling_block_face_sprite(f.state) else {
                return;
            };
            let light = self.world.light(x, y + 1, z);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let start = out.len();
            self.mark_motion(start, Self::MOTION_OBJECT | u64::from(f.id));
            self.mark_entity(start, "minecraft:falling_block");
            self.falling_model_vertices(f.state, f.start_pos, o, packed, out);
            let tint = horizon_client::mobs::render::abgr(tint);
            for vertex in &mut out[start..] {
                vertex.color = horizon_client::hud_layout::multiply(vertex.color, tint);
            }
        }
    }
}
