//! The mob pass's first half, and the bodies it lets the frame pool pose ahead.

use super::{EntityCullDecision, Game, Mob, Species, invisible_pass};
use horizon_client::mobs::held::{self, HandItems};
use horizon_client::mobs::render::RenderPacks;
use horizon_client::scoreboard::Team;
use horizon_client::mobs::skin_batch::{self, Bodies, Body};

/// What every mob of a frame is looked at with.
#[derive(Clone, Copy)]
pub(super) struct View<'t> {
    pub camera: glam::DVec3,
    pub alpha: f64,
    pub scale: f64,
    pub viewer: Option<&'t Team>,
    pub precheck: bool,
    pub section_precheck: bool,
}

/// What a mob in sight is drawn as.
pub(super) struct Visit {
    pub is_player: bool,
    pub beam: Option<(f32, f32)>,
    pub outline: Option<u32>,
    pub invisible: bool,
    pub seen_invisible: bool,
    pub pass: invisible_pass::InvisibleMobPass,
    pub culling: EntityCullDecision,
    /// Past `simpleDistantMobs`, and nothing about it that must stay whole.
    pub distant: bool,
}

/// Whether a far mob's pose may be drawn again: one the GPU poses from the
/// atlas, with no hurt or death tint that must show at once.
pub(super) fn reuses_pose(mob: &Mob) -> bool {
    // A creaking tearing down dies with no red tint and animates all the way.
    mob.skin.is_none() && mob.death_time == 0 && !horizon_client::mobs::render::red_overlay(mob)
}

/// A mob looked at: its id, its visit, and its body's place among the posed
/// ones with the light it was posed in.
type Looked = (u32, Option<Visit>, Option<(usize, u32)>);

/// The frame's mobs looked at before any is drawn, in the list's order, and the
/// bodies posed for those whose model draws as it is.
pub(super) struct Ahead {
    visits: std::iter::Peekable<std::vec::IntoIter<Looked>>,
    pub bodies: Bodies,
}

impl Ahead {
    /// The visit of the mob being drawn, and its body's place in `bodies` and
    /// light. `None` for a mob that wasn't looked at.
    pub fn take(&mut self, id: u32) -> Option<(Option<Visit>, Option<(usize, u32)>)> {
        self.visits
            .next_if(|(next, ..)| *next == id)
            .map(|(_, visit, body)| (visit, body))
    }
}

impl Game<'_> {
    pub(super) fn mob_visit(&self, mob: &Mob, view: &View<'_>) -> Option<Visit> {
        use super::super::entity::RenderEntityBounds as _;
        let View {
            camera,
            alpha,
            scale,
            viewer,
            precheck,
            section_precheck,
        } = *view;
            // LevelRenderer: the entity the view looks out of is not drawn
            // in first person.
            if self.hides_as_camera(mob.id) {
                return None;
            }
            let is_player = &*mob.kind.id == "minecraft:player";
            let d = glam::DVec3::new(mob.position.x, mob.position.y, mob.position.z) - camera;
            // Entity.shouldRenderAtSqrDistance: 64 times the bounding box's
            // mean edge, scaled by the view scale. RemotePlayer's box counts
            // ten times.
            let (w, h, _) = mob.dims();
            let edge = (w + h + w) / 3.0 * if is_player { 10.0 } else { 1.0 };
            let range = edge * 64.0 * scale;
            if d.length_squared() >= range * range {
                return None;
            }
            let beam = horizon_client::mobs::guardian::beam(mob, alpha as f32);
            // EntityRenderer.shouldRender: the renderer's interpolated culling box,
            // grown by 0.5 (GuardianRenderer also draws while its beam is out). One only the
            // ray scene's entity layer reaches is its alone (`ray_only`), with no outline.
            let mut sight = super::super::entity_culling::Sight {
                camera: true,
                rays: false,
            };
            if beam.is_none() {
                let (lo, hi) =
                    horizon_client_gameplay::entity_occlusion::cull_box_with_dims(mob, alpha, w, h);
                let (lo, hi) = (
                    (lo - camera - glam::DVec3::splat(0.5)).as_vec3(),
                    (hi - camera + glam::DVec3::splat(0.5)).as_vec3(),
                );
                sight = self.sight(lo, hi)?;
            }
            let outline = self.mob_outline(mob).filter(|_| sight.camera);
            // Entity.DATA_SHARED_FLAGS_ID invisible (the flag the invisibility
            // effect sets): `LivingEntityRenderer.submit` skips only the body (its
            // outline still draws for a glowing mob, `getRenderType`) and runs every
            // layer, so armour, held items, the head item, eyes, saddles and a carried
            // block stay (`render::layers` leaves out the layers that check
            // `isInvisible`), and a sulfur cube keeps its contained block
            // (`SulfurCubeInnerLayer.submit`).
            let invisible = mob.is_invisible();
            // Entity.isInvisibleTo(viewer): a spectator sees it anyway, the
            // body forced translucent (`LivingEntityRenderer.submit`).
            let seen_invisible = invisible
                && !horizon_client::scoreboard::invisible_to(
                    self.mob_team_of(mob),
                    viewer,
                    self.spectator(),
                    true,
                );
            // An invisible sulfur cube holding a renderable block also runs any registered
            // mod living renderer (`mod_living_renderer_geometry`), which takes ownership
            // and suppresses `sulfur_cube_body_geometry` when present.
            let sulfur_cube_block = mob.species() == Species::SulfurCube
                && self.sulfur_cube_contained_block(mob).is_some();
            // The body no one sees, its layers drawn. Not for an illusioner, whose
            // renderer draws its mirror images instead (`IllusionerRenderer.submit`), nor
            // for a type a mod draws itself (`register_entity_renderers`): its renderer
            // is told nothing of invisibility, so it would draw the body.
            let pass = invisible_pass::invisible_mob_pass(
                mob.species(),
                invisible,
                seen_invisible,
                outline.is_some(),
                sulfur_cube_block,
                super::super::native_entity_renderers::living_renderer(mob).is_some(),
            );
            // A sulfur cube a mod draws stays in the loop for the mod's hooks; what its
            // renderer drew is cut below, as for any invisible mob the loop draws whole.
            if pass.skip {
                return None;
            }
            let culling = if precheck
                && sight.camera
                && outline.is_none()
                && !is_player
                && mob.kind.id.starts_with("minecraft:")
                && (0..6).all(|slot| mob.extra.slot_stack(slot).is_none())
                && beam.is_none()
            {
                self.entity_cull_decision(mob, alpha)
            } else if !precheck
                && sight.camera
                && outline.is_none()
                && !is_player
                && mob.kind.id.starts_with("minecraft:")
                && mob.extra.equipment.is_empty()
                && beam.is_none()
                && section_precheck
                && super::super::native_entity_renderers::living_renderer(mob).is_none()
                && !mob.render_glowing(self)
                && self.terrain_sections_occlude(
                    mob.render_bounds(alpha)
                        .inflate(horizon_core::geometry::Vec3::new(1.0e-4, 1.0e-4, 1.0e-4)),
                )
            {
                // In sections the cave-culling graph cannot reach: no terrain is drawn there, so
                // no model needs building. Works while the camera moves and with mods loaded
                // (the occlusion queries below need a still camera and no mods).
                EntityCullDecision::Hidden
            } else {
                EntityCullDecision::CheckVertices
            };
            let culling = self.sighted_decision(sight, || culling);
            // Never a glowing, burning or invisible mob (its layers are all there is to see),
            // nor a boss.
            let whole = outline.is_some()
                || invisible
                || mob.is_on_fire()
                || mob.species() == Species::Wither;
            let from = self.settings.horizon.simple_distant_mobs;
            let distant = !whole
                && !culling.hides_entity()
                && self
                    .distant_mobs
                    .borrow_mut()
                    .far(mob.id, d.length_squared(), from);
            (!culling.hides_entity()).then_some(Visit {
                is_player,
                beam,
                outline,
                invisible,
                seen_invisible,
                pass,
                culling,
                distant,
            })
    }

    /// Looks at every mob and poses the ordinary ones' bodies on the frame pool:
    /// those the draw loop would pose itself with nothing of their own to add.
    /// `None` when too few to share, or no one to share with.
    pub(super) fn pose_mob_bodies(&self, view: &View<'_>, packs: &RenderPacks<'_>) -> Option<Ahead> {
        // Where frames don't share, four threads still share a large crowd while nothing loads.
        let few = horizon_client::parallel::frame_lanes() < 2;
        let min = if few {
            horizon_client::parallel::CROWD_BODIES
        } else {
            skin_batch::MIN_BODIES
        };
        if self.mobs.len() < min {
            return None;
        }
        let _crowd = if few {
            Some(horizon_client::parallel::share_crowd()?)
        } else {
            None
        };
        let mut bodies = Vec::with_capacity(self.mobs.len());
        let mut visits = Vec::with_capacity(self.mobs.len());
        for mob in self.mobs.iter() {
            let visit = self.mob_visit(mob, view);
            let posed = visit.as_ref().is_some_and(|v| {
                !v.is_player
                    && !v.invisible
                    && !v.seen_invisible
                    && !v.pass.layers_only
                    && !v.pass.illusioner_mirrors
                    && !horizon_client::mobs::render::avatar(mob)
                    && mob.skin.is_none()
                    && !matches!(
                        mob.species(),
                        Species::Blaze
                            | Species::MagmaCube
                            | Species::GlowSquid
                            | Species::SulfurCube
                    )
            });
            // A far mob that draws its last pose again needs no body.
            let distant = visit.as_ref().is_some_and(|v| v.distant);
            let posed = posed
                && !(distant && reuses_pose(mob) && self.distant_mobs.borrow().kept(mob.id).is_some());
            let body = posed.then(|| {
                let light = self.mob_packed_light(mob, view.alpha);
                let mut worn = self.mob_armor_layers(mob);
                if distant {
                    worn.armor = Default::default();
                }
                bodies.push(Body {
                    mob,
                    light,
                    worn,
                    held: !distant
                        && held::only_hands(mob)
                        && horizon_client::mobs::render::layers_shown(mob),
                });
                (bodies.len() - 1, light)
            });
            visits.push((mob.id, visit, body));
        }
        // Too few to share: each is posed where it is drawn.
        if bodies.len() < min {
            bodies.clear();
            visits.iter_mut().for_each(|(.., body)| *body = None);
        }
        // A pack's `core/item` draws only quads posed on the CPU.
        let items = (!self.gui.atlas.core_models().item
            && bodies.iter().any(|b| b.held))
        .then(|| HandItems {
            renderer: &self.pack.item_renderer,
            sprites: &self.gui.atlas.sprites,
            luminance: self.luminance(),
            hdr_on: self.renderer.as_ref().is_some_and(|r| r.hdr_on()),
            lights: horizon_client::block_entity_render::diffuse_lights(self.nether_lighting()),
        });
        let bodies = skin_batch::pose(
            &self.skin_models.borrow(),
            &bodies,
            view.alpha as f32,
            view.camera,
            &self.gui.atlas.sprites,
            self.res.mob_data(),
            packs,
            items.as_ref(),
        );
        Some(Ahead {
            visits: visits.into_iter().peekable(),
            bodies,
        })
    }
}
