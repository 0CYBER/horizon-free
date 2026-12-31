//! The mods' hooks around the drawing of each entity that isn't living: `render_non_living_pre`
//! and `render_non_living_post`, what `render_living_pre` and `render_living_post` are to mobs and
//! players (`native_mob_draw`).
//!
//! Each family of entities (boats, dropped items, ...) has a drawer of its own, which decides by
//! its own rules whether an entity is in view. So the pre hook is asked in the drawer, at the
//! point where it goes on to draw ([`Game::mod_entity_pre`]). The post hook is asked by whoever
//! called the drawer ([`Game::mod_entity_post`]): a drawer returns from many places, and none of
//! them can forget it that way. Between the two the entity waits in [`DRAWN`].
//!
//! What a hook draws is culled, outlined and given to the ray scene on its own, as the entity it
//! belongs to: the drawers never see it.

use super::entity_culling::EntityCullDecision;
use super::{Game, native_block_entity_draw::BlockEntityDraw};
use glam::{DVec3, Mat4};
use horizon_client::{block_entity_render::diffuse_lights, mesher::Vertex};
use mod_api::{
    EntityRenderState, EntityRenderStateValues, EntityTransform, HookId, ItemRenderState,
};
use std::cell::{Cell, RefCell};

/// What a drawer knows of the entity it is about to draw.
pub(in crate::game) struct Thing<'a> {
    id: u32,
    /// Its type (`minecraft:oak_boat`).
    kind: &'a str,
    partial: f32,
    transform: EntityTransform,
    /// Its `Entity.tickCount`; none for a family that keeps none.
    ticks: Option<f32>,
    item: Option<ItemRenderState>,
    draw: ThingDraw,
}

/// How what a mod draws with the entity is drawn.
struct ThingDraw {
    /// Where the frame draws the entity, in the world.
    at: DVec3,
    /// Packed as the entity pass packs it; none for the light of the block it is in.
    light: Option<u32>,
    culling: EntityCullDecision,
    /// The entity's glowing outline.
    outline: Option<u32>,
    /// The drawer's caller names what the pre hook draws as the entity's run (`Game::lit`).
    in_run: bool,
}

impl<'a> Thing<'a> {
    /// The entity `partial` of the way from where it stood at the previous tick to where it
    /// stands, facing nowhere of its own.
    pub(in crate::game) fn new(
        id: u32,
        kind: &'a str,
        partial: f32,
        previous: DVec3,
        position: DVec3,
    ) -> Self {
        Self {
            id,
            kind,
            partial,
            transform: EntityTransform::new(position.into(), previous.into(), [0.0; 2], None),
            ticks: None,
            item: None,
            draw: ThingDraw {
                at: previous.lerp(position, f64::from(partial)),
                light: None,
                culling: EntityCullDecision::Bypass,
                outline: None,
                in_run: false,
            },
        }
    }

    /// Its `[yaw, pitch]` at the previous tick, for a family that keeps it, and now.
    pub(in crate::game) fn turned(
        mut self,
        previous: Option<[f32; 2]>,
        rotation: [f32; 2],
    ) -> Self {
        self.transform.previous_rotation = previous;
        self.transform.rotation = rotation;
        self
    }

    pub(in crate::game) fn aged(mut self, ticks: f32) -> Self {
        self.ticks = Some(ticks);
        self
    }

    pub(in crate::game) fn item(mut self, item: ItemRenderState) -> Self {
        self.item = Some(item);
        self
    }

    /// Drawn off its interpolated position (a minecart on its rail).
    pub(in crate::game) fn drawn_at(mut self, at: DVec3) -> Self {
        self.draw.at = at;
        self
    }

    pub(in crate::game) fn lit(mut self, light: u32) -> Self {
        self.draw.light = Some(light);
        self
    }

    pub(in crate::game) fn culled(mut self, culling: EntityCullDecision) -> Self {
        self.draw.culling = culling;
        self
    }

    /// Culled by the view alone: one the `camera` doesn't see is the ray scene's.
    pub(in crate::game) fn seen(self, camera: bool) -> Self {
        self.culled(if camera {
            EntityCullDecision::Bypass
        } else {
            EntityCullDecision::Rays
        })
    }

    pub(in crate::game) fn outlined(mut self, outline: Option<u32>) -> Self {
        self.draw.outline = outline;
        self
    }

    pub(in crate::game) fn in_run(mut self) -> Self {
        self.draw.in_run = true;
        self
    }
}

/// An entity whose pre hook let it be drawn, until its post hook.
struct Drawn {
    kind: String,
    state: EntityRenderState,
    transform: EntityTransform,
    draw: ThingDraw,
}

thread_local! {
    /// Whether a mod listens to the pre and to the post hook this frame.
    static LISTENED: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    /// The entity being drawn on this thread, while a mod listens to `render_non_living_post`.
    static DRAWN: RefCell<Option<Drawn>> = const { RefCell::new(None) };
    /// The id of the last entity a hook was asked about, and what the mods' render-state modifiers
    /// made for it, for its registered renderer.
    static VALUES: RefCell<Option<(u32, EntityRenderStateValues)>> = const { RefCell::new(None) };
}

/// Asks once a frame which of the two hooks have listeners (`native_mob_draw`).
pub(super) fn begin_entity_frame() {
    LISTENED.set((
        mod_api::__private::listened(HookId::RenderNonLivingPre),
        mod_api::__private::listened(HookId::RenderNonLivingPost),
    ));
    DRAWN.set(None);
    VALUES.set(None);
}

/// The modifiers' values for entity `id`, while it is the one being drawn between the hooks.
pub(super) fn values_of(id: u32) -> Option<EntityRenderStateValues> {
    VALUES.with_borrow(|values| {
        let (of, values) = values.as_ref()?;
        (*of == id).then(|| values.clone())
    })
}

pub(in crate::game) fn pre_listened() -> bool {
    LISTENED.get().0
}

pub(in crate::game) fn post_listened() -> bool {
    LISTENED.get().1
}

/// Whether `render_non_living_post` is still to be asked about entity `id`.
pub(in crate::game) fn post_awaits(id: u32) -> bool {
    DRAWN.with_borrow(|drawn| drawn.as_ref().is_some_and(|d| d.state.id == id))
}

/// Gives what entity `id`'s post hook draws the outline its drawer resolved after the pre hook.
pub(in crate::game) fn outline_post(id: u32, rgb: u32) {
    DRAWN.with_borrow_mut(|drawn| {
        if let Some(drawn) = drawn.as_mut().filter(|d| d.state.id == id) {
            drawn.draw.outline = Some(rgb);
        }
    });
}

impl Game<'_> {
    /// Asks the mods' `render_non_living_pre` about the entity a drawer is about to draw, `thing`,
    /// which is made only when a mod listens. False when one canceled it: the drawer leaves it
    /// out, and so do the frame's later passes ([`Game::render_canceled`]).
    #[inline]
    pub(in crate::game) fn mod_entity_pre<'a>(
        &self,
        camera: DVec3,
        out: &mut Vec<Vertex>,
        thing: impl FnOnce() -> Thing<'a>,
    ) -> bool {
        // Each entity in view, each frame, thousands of dropped items included.
        LISTENED.get() == (false, false) || self.ask_entity_pre(camera, out, thing())
    }

    fn ask_entity_pre(&self, camera: DVec3, out: &mut Vec<Vertex>, thing: Thing<'_>) -> bool {
        let Thing {
            id,
            kind,
            partial,
            transform,
            ticks,
            item,
            draw,
        } = thing;
        let entity = self.entity(id);
        let ticks = ticks
            .or_else(|| Some(self.entity_tick_count(entity?)? as f32))
            .unwrap_or(0.0);
        let [yaw, pitch] = transform.rotation_at(partial);
        let mut state: EntityRenderState = mod_api::__private::built::EntityRenderState {
            id,
            partial,
            age: ticks + partial,
            yaw,
            pitch,
            living: None,
            item,
            values: Default::default(),
        }
        .into();
        VALUES.set(None);
        if let Some(entity) = entity
            && super::native_entity_render_state_modifiers::enabled()
        {
            super::native_entity_render_state_modifiers::apply(self, entity, kind, &mut state);
            VALUES.set(Some((id, state.values.clone())));
        }
        if pre_listened() {
            let mut canceled = false;
            self.thing_draw(
                kind,
                &state,
                transform,
                &draw,
                !draw.in_run,
                camera,
                out,
                |draw| {
                    self.native_render_non_living_pre(kind, &state, draw, &mut canceled);
                },
            );
            if canceled {
                // One not yet given an id (0) can't be told apart from another.
                if id != 0 {
                    self.cancel_render(id);
                }
                return false;
            }
        }
        if post_listened() {
            DRAWN.set(Some(Drawn {
                kind: kind.into(),
                state,
                transform,
                draw,
            }));
        }
        true
    }

    /// Asks the mods' `render_non_living_post` about the entity a drawer has just drawn: nothing
    /// when it was culled or canceled, or no mod listens.
    pub(in crate::game) fn mod_entity_post(&self, camera: DVec3, out: &mut Vec<Vertex>) {
        let Some(drawn) = DRAWN.take() else {
            return;
        };
        let Drawn {
            kind,
            state,
            transform,
            draw,
        } = &drawn;
        self.thing_draw(kind, state, *transform, draw, true, camera, out, |draw| {
            self.native_render_non_living_post(kind, state, draw);
        });
    }

    /// Gives `hook` a draw at the entity, not turned, and adds what it draws to `out` as a part of
    /// the entity: seen by the camera or by the ray scene alone, hidden behind blocks, and glowing
    /// as the entity is. `run` names it as an entity's to a pack's lighting (`Game::lit_entity`).
    fn thing_draw(
        &self,
        kind: &str,
        state: &EntityRenderState,
        transform: EntityTransform,
        thing: &ThingDraw,
        run: bool,
        camera: DVec3,
        out: &mut Vec<Vertex>,
        hook: impl FnOnce(&mut BlockEntityDraw),
    ) {
        let block = thing.at.to_array().map(|c| c.floor() as i32);
        let light = thing.light.unwrap_or_else(|| {
            let light = self.world.light(block[0], block[1], block[2]);
            horizon_client::block_entity_render::vertex_light(light)
        });
        let start = out.len();
        let mut draw = BlockEntityDraw::posed(
            state.partial,
            self.world.game_time,
            light,
            block,
            Mat4::from_translation((thing.at - camera).as_vec3()),
            diffuse_lights(self.nether_lighting()),
            std::mem::take(out),
        )
        .animated(self.animation_time())
        .with_entity_transform(Some(transform));
        hook(&mut draw);
        *out = draw.into_vertices();
        if out.len() <= start {
            return;
        }
        // To a shader pack it is this entity's, not the last one's or its item's. A text
        // display's blends, and is marked so.
        if kind != "minecraft:text_display" {
            self.mark_entity(start, kind);
        }
        if thing.culling.rays_only() {
            return self.ray_only(out, start);
        }
        if let Some(rgb) = thing.outline {
            self.mark_outline(&out[start..], rgb);
        } else if thing.culling.checks_vertices() {
            self.culled_for_rays(|| self.cull_entity_vertices(out, start));
        }
        if run {
            self.lit_entity(start..out.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{boats::Boat, native_entity_refs::tests::with_client_game};
    use glam::Vec3;
    use horizon_client::gfx::Frustum;
    use mod_api::{
        ClientHost, EntityOutlineEvent, Flow, Hooks, ModEntry, RenderNonLivingPostEvent,
        RenderNonLivingPreEvent,
    };
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    const CAMERA: DVec3 = DVec3::new(0.0, 65.0, 0.0);
    /// The vertices of one quad.
    const QUAD: usize = 4;

    type Log = Arc<Mutex<Vec<String>>>;

    /// Hides `hides`, draws a quad in each hook, notes every entity it is asked about, and makes
    /// everything glow.
    struct Hider {
        hides: &'static str,
        log: Log,
    }

    fn quad(draw: &mut dyn mod_api::BlockEntityDrawContext) {
        let corners = [
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        assert!(draw.quad("block/stone", corners, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF));
    }

    #[mod_api::__subscriptions]
    impl Hooks for Hider {
        fn render_non_living_pre(
            &self,
            _: &dyn ClientHost,
            event: &mut RenderNonLivingPreEvent<'_>,
        ) -> Flow {
            quad(event.draw);
            let at = event.draw.entity_transform().unwrap().position;
            self.log
                .lock()
                .unwrap()
                .push(format!("pre {} {at:?}", event.kind));
            if event.kind == self.hides {
                return Flow::Cancel;
            }
            Flow::Continue
        }
        fn render_non_living_post(
            &self,
            _: &dyn ClientHost,
            event: &mut RenderNonLivingPostEvent<'_>,
        ) {
            quad(event.draw);
            self.log
                .lock()
                .unwrap()
                .push(format!("post {}", event.kind));
        }
        fn entity_outline(&self, _: &dyn ClientHost, event: &mut EntityOutlineEvent<'_>) {
            *event.outline = Some(0xFF_0000);
        }
    }

    fn with_hider(hides: &'static str, check: impl FnOnce(&mut Game<'_>)) -> Vec<String> {
        let log: Log = Arc::default();
        let hider = Hider {
            hides,
            log: log.clone(),
        };
        let mods: mod_api::Mods = vec![ModEntry::new("hide", Box::new(hider))].into();
        with_mods(mods, || with_client_game(check));
        std::mem::take(&mut log.lock().unwrap())
    }

    /// Puts boats of these woods at `z`, numbered from 100.
    fn boats(game: &mut Game<'_>, woods: &[&str], z: f64) {
        game.boats.clear();
        for (id, wood) in (100..).zip(woods) {
            let at = horizon_core::geometry::Vec3::new(0.0, 64.0, z);
            game.boats.push(Boat::new(id, (*wood).into(), at, 0.0));
        }
    }

    fn frame(game: &mut Game<'_>) -> usize {
        game.prepare_entity_culling(CAMERA);
        let mut out = Vec::new();
        game.joined_geometry(CAMERA, 1.0, None, &mut out, &mut Vec::new());
        out.len()
    }

    /// All the entity geometry of a frame.
    fn whole_frame(game: &mut Game<'_>) -> Vec<Vertex> {
        game.entity_geometry(CAMERA, 1.0, None, Vec::new(), &mut Vec::new())
            .0
    }

    fn bytes(vertices: &[Vertex]) -> &[u8] {
        bytemuck::cast_slice(vertices)
    }

    /// A canceled boat draws only what the mod drew, casts no shadow and gets no post hook; a
    /// spruce one beside it draws as it does without the mod, with both hooks.
    #[test]
    #[ignore = "daily"]
    fn a_mod_hides_one_type_of_boat() {
        let mut spruce = 0;
        with_client_game(|game| {
            boats(game, &["spruce"], 4.0);
            spruce = frame(game);
        });
        assert_ne!(spruce, 0);
        let log = with_hider("minecraft:oak_boat", |game| {
            boats(game, &["oak", "spruce"], 4.0);
            assert_eq!(frame(game), spruce + 3 * QUAD);
            assert_eq!(game.entity_shadow_casters(1.0).count(), 1);
        });
        assert_eq!(
            log,
            [
                "pre minecraft:oak_boat [0.0, 64.0, 4.0]",
                "pre minecraft:spruce_boat [0.0, 64.0, 4.0]",
                "post minecraft:spruce_boat"
            ]
        );
    }

    /// A boat behind the camera that only the ray scene reaches: what the mod draws with it goes
    /// there too, and nothing of either to the camera, canceled or not.
    #[test]
    #[ignore = "daily"]
    fn what_a_mod_draws_with_an_entity_out_of_view_is_the_ray_scenes_alone() {
        let ray_frame = |game: &mut Game<'_>| {
            boats(game, &["oak"], 4.0);
            game.prepare_entity_culling(CAMERA);
            let ahead = Frustum::boxed(Vec3::splat(-64.0), Vec3::new(64.0, 64.0, 0.0));
            game.view_frustum = Some(ahead.into());
            game.native_shaders.ray_reach =
                Some(Frustum::boxed(Vec3::splat(-144.0), Vec3::splat(144.0)));
            let mut out = Vec::new();
            game.joined_geometry(CAMERA, 1.0, None, &mut out, &mut Vec::new());
            assert!(out.is_empty());
            game.native_shaders.ray_only.get_mut().len()
        };
        let mut boat = 0;
        with_client_game(|game| boat = ray_frame(game));
        assert_ne!(boat, 0);
        with_hider("", |game| assert_eq!(ray_frame(game), boat + 2 * QUAD));
        with_hider("minecraft:oak_boat", |game| {
            assert_eq!(ray_frame(game), QUAD)
        });
    }

    /// What a mod draws with a glowing item glows with it. Canceled, a burning item leaves
    /// nothing: no outline of its own, no flames, no shadow.
    #[test]
    #[ignore = "daily"]
    fn a_hidden_item_leaves_no_flames_shadow_or_outline() {
        let item_frame = |game: &mut Game<'_>| {
            game.boats.clear();
            game.dropped.clear();
            let stack = horizon_client::items::ItemStack::new("minecraft:diamond", 1);
            game.spawn_item(stack, [0.0, 64.0, 4.0], [0.0; 3], 0)
                .unwrap();
            game.dropped[0].fire_ticks = 100;
            let mut flames = Vec::new();
            game.dropped_item_flames(CAMERA, 1.0, None, &mut flames);
            assert!(!flames.is_empty());
            game.glowing_vertices.get_mut().clear();
            let mut out = whole_frame(game);
            let glowing = game.glowing_vertices.get_mut().len();
            let casters = game.entity_shadow_casters(1.0).count();
            let item = out.split_off(flames.len()).len();
            // The flames come first in the frame, whoever listens.
            let shown = out.as_chunks::<4>().0.iter();
            let shown = shown.filter(|quad| quad[0].pos != quad[2].pos).count();
            assert!(shown == 0 || bytes(&out) == bytes(&flames));
            (item, glowing, shown != 0, casters)
        };
        let mut item = 0;
        with_client_game(|game| {
            item = item_frame(game).0;
            assert_eq!(item_frame(game), (item, 0, true, 1));
        });
        assert_ne!(item, 0);
        let both = item + 2 * QUAD;
        with_hider("", |game| {
            assert_eq!(item_frame(game), (both, both, true, 1))
        });
        with_hider("minecraft:item", |game| {
            assert_eq!(item_frame(game), (QUAD, QUAD, false, 0));
        });
    }

    /// A pig and an oak boat on leads from one fence knot, and a lightning bolt.
    fn leads_and_bolt(game: &mut Game<'_>) {
        use horizon_client::mobs::{Mob, leash::Holder};
        let fence = [0, 64, 6];
        boats(game, &["oak"], 4.0);
        game.boats
            .update(0, |boat| boat.leash = Some(Holder::Knot(fence)));
        let kind = game.res.mob_types()["minecraft:pig"].clone();
        let at = horizon_core::geometry::Vec3::new(2.0, 64.0, 4.0);
        let mut pig = Mob::new(90, kind, at, 0.0);
        pig.extra.leash = Some(Holder::Knot(fence));
        game.mobs.clear();
        game.mobs.push(pig);
        game.remote_knots.insert(91, fence);
        game.bolts.clear();
        game.spawn_remote_bolt(92, [0.5, 64.0, 8.5]);
    }

    /// Lightning, which has a pass of its own, a fence knot, and a boat's lead can be hidden.
    #[test]
    #[ignore = "daily"]
    fn a_mod_hides_lightning_a_knot_and_a_boats_lead() {
        let lead_frame = |game: &mut Game<'_>| {
            leads_and_bolt(game);
            whole_frame(game);
            let mut leads = Vec::new();
            game.leash_geometry(CAMERA, 1.0, &mut leads);
            (leads.len(), game.drawn_bolts(CAMERA).len())
        };
        let mut plain = 0;
        with_client_game(|game| {
            let (leads, bolts) = lead_frame(game);
            assert_eq!(bolts, 1);
            plain = leads;
        });
        // A knot is a box: six quads. The boat and the pig hang on one rope each.
        let knot = 6 * QUAD;
        let rope = (plain - knot) / 2;
        assert_ne!(rope, 0);
        with_hider("minecraft:lightning_bolt", |game| {
            assert_eq!(lead_frame(game), (plain + 2 * QUAD, 0));
        });
        with_hider("minecraft:leash_knot", |game| {
            assert_eq!(lead_frame(game), (2 * rope + QUAD, 1));
        });
        with_hider("minecraft:oak_boat", |game| {
            assert_eq!(lead_frame(game), (rope + knot + 2 * QUAD, 1));
        });
    }

    /// Every entity type of the game that isn't a mob, sent by a server, is asked about when it is
    /// drawn, but for those the hook's documentation names.
    #[test]
    #[ignore = "daily"]
    fn every_type_that_is_not_living_is_asked_about() {
        use crate::game::native_client_session::tests::logged_client;
        use horizon_client::items::ItemStack;
        use horizon_protocol::entity_data::Value;
        use horizon_protocol::packets::play::{self, Clientbound as C};
        let mut kinds = Vec::new();
        let log = with_hider("", |game| {
            let _server = logged_client(game);
            leads_and_bolt(game);
            game.boats.clear();
            game.bolts.clear();
            let (own, builtin) = {
                let remote = game.remote.as_ref().unwrap();
                (remote.entity_id, remote.builtin.clone())
            };
            let names = horizon_protocol::adapter::pinned_ids::entity_type::NAMES;
            kinds = names
                .iter()
                .copied()
                .filter(|kind| !game.res.mob_types().contains_key(*kind))
                .collect();
            let types = builtin.get("minecraft:entity_type").unwrap();
            // Ten apart: a dragon's parts take the eight ids after its own.
            for (id, kind) in (200..).step_by(10).zip(&kinds) {
                if *kind == "minecraft:player" {
                    continue;
                }
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id,
                    uuid: id as u128,
                    kind: types.id(kind).unwrap(),
                    position: [0.5, 64.0, 6.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: match *kind {
                        // The state of a stone block.
                        "minecraft:falling_block" => 1,
                        "minecraft:fishing_bobber" => own,
                        _ => 0,
                    },
                }))
                .unwrap();
                let shows = match *kind {
                    "minecraft:item" => (8, 7, {
                        let stack = ItemStack::new("minecraft:diamond", 1);
                        Value::Item(game.to_network(&Some(stack)))
                    }),
                    // A display is drawn once it was sent what it shows.
                    "minecraft:block_display" => (23, 14, Value::Id(1)),
                    "minecraft:item_display" => (23, 7, {
                        let stack = ItemStack::new("minecraft:diamond", 1);
                        Value::Item(game.to_network(&Some(stack)))
                    }),
                    "minecraft:text_display" => (
                        23,
                        5,
                        Value::Text(horizon_core::nbt::Tag::String("Text".into())),
                    ),
                    _ => continue,
                };
                let values = vec![shows];
                game.handle_packet(C::SetEntityData(play::SetEntityData { id, values }))
                    .unwrap();
            }
            game.fangs.list.for_each_mut(|fangs| fangs.started = true);
            // A display shows what it was sent from its next tick on.
            game.tick_text_displays();
            whole_frame(game);
        });
        let asked = |hook: &str, kind: &str| {
            let line = format!("{hook} {kind}");
            log.iter()
                .any(|l| *l == line || l.starts_with(&format!("{line} ")))
        };
        let left_out: Vec<_> = (kinds.iter().copied())
            .filter(|kind| !asked("pre", kind) || !asked("post", kind))
            .collect();
        assert_eq!(
            left_out,
            [
                // Nothing is drawn for these three.
                "minecraft:area_effect_cloud",
                // Living, with neither pair of hooks yet.
                "minecraft:armor_stand",
                "minecraft:ender_dragon",
                "minecraft:interaction",
                "minecraft:marker",
                // `render_player_pre`.
                "minecraft:player",
            ]
        );
    }
}
