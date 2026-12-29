//! Real entity-pass vertices and the spans a pack receives, not a second merge of join stamps.
use super::{BlockIds, Game, Macros, PackIds, Properties};
use crate::game::{
    execution_role::ExecutionRole,
    general::general_type_catalog,
    native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_client_game},
};
use horizon_core::position::ChunkPos;
use horizon_protocol::{
    attachment_sync, general_entity,
    packets::{
        configuration::CustomPayload,
        play::{self, Clientbound as C},
    },
};
use mod_api::{
    BlockEntityDrawContext, ClientHost, EntityRenderState, EntityRenderer, Flow,
    GeneralEntityCategory, GeneralSavePolicy, Hooks, RegisterEntityRenderersEvent, Registrar,
    RegistrationContext, RenderNonLivingPostEvent, RenderNonLivingPreEvent,
};
use std::sync::{Arc, Mutex};

type Events = Arc<Mutex<Vec<(&'static str, u32)>>>;
struct Scene(Events);

impl EntityRenderer for Scene {
    fn submit(
        &self,
        state: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let event = if state.living.is_some() {
            "living"
        } else {
            "body"
        };
        self.0.lock().unwrap().push((event, state.id));
        let corners = [[0., 1., 0.], [0., 0., 0.], [1., 0., 0.], [1., 1., 0.]];
        assert!(draw.quad("block/stone", corners, [0., 0., 16., 16.], 0xFF_FFFF));
        Ok(())
    }
}

#[mod_api::__subscriptions]
impl Hooks for Scene {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for path in ["body", "cancel", "unpainted"] {
            r.declare_general_entity(
                path,
                GeneralEntityCategory::Misc,
                1.,
                1.,
                GeneralSavePolicy::Save,
                true,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
        }
    }

    fn register_entity_renderers(
        &self,
        _: &RegistrationContext,
        event: &mut RegisterEntityRenderersEvent<'_>,
    ) {
        for kind in ["order:body", "order:cancel", "minecraft:cow"] {
            event
                .renderers
                .register(kind.into(), Arc::new(Scene(self.0.clone())));
        }
    }

    fn render_non_living_pre(
        &self,
        _: &dyn ClientHost,
        event: &mut RenderNonLivingPreEvent<'_>,
    ) -> Flow {
        if event.kind.starts_with("order:") {
            self.0.lock().unwrap().push(("pre", event.entity.id));
        }
        if event.kind == "order:cancel" {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn render_non_living_post(&self, _: &dyn ClientHost, event: &mut RenderNonLivingPostEvent<'_>) {
        if event.kind.starts_with("order:") {
            self.0.lock().unwrap().push(("post", event.entity.id));
        }
    }
}

fn with_scene(test: &str, check: impl FnOnce(&mut Game<'_>, &Events)) {
    // Renderer registrations live for the process, including across resource reloads.
    if std::env::var_os("HORIZON_JOINED_BODIES_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("game::shader_packs::joined_bodies_tests::{test}"),
                "--include-ignored",
                "--nocapture",
            ])
            .env("HORIZON_JOINED_BODIES_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
    let events = Events::default();
    let mods = vec![mod_api::ModEntry::new(
        "order",
        Box::new(Scene(events.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::mods::register_entity_renderers(ExecutionRole::Client);
        with_client_game(|game| {
            game.resolve_entity_renderers();
            game.settings.entity_shadows = false;
            let properties = Properties::parse(
                "entity.11=order:body\nentity.22=minecraft:cow\nentity.33=minecraft:end_crystal\nentity.44=minecraft:end_crystal_beam\nentity.55=minecraft:ender_dragon\nentity.66=minecraft:tnt\n",
                &Macros::standard(),
            );
            game.pack_ids = Some(PackIds {
                entities: BlockIds::parse_kind(&properties, "entity").into_plain(),
                ..Default::default()
            });
            let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            check(game, &events);
        });
    });
}

/// The pack id and, for the two replacement models, the left edge of their one stone quad.
fn frame(game: &mut Game<'_>) -> Vec<(i32, Option<f32>)> {
    let mut additive = Vec::new();
    let camera = glam::DVec3::new(0., 64., 0.);
    let out = game
        .entity_geometry(camera, 1., None, Vec::new(), &mut additive)
        .0;
    let spans = game.entity_spans.borrow();
    let motion = game.entity_motion.borrow();
    let mut bodies = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        let start = span.start as usize;
        if span.id == 0 || start >= out.len() {
            continue;
        }
        let end = spans
            .get(i + 1)
            .map_or(out.len(), |next| next.start as usize);
        let vertices = &out[start..end];
        let object = motion
            .iter()
            .rev()
            .find(|m| m.0 <= span.start)
            .map_or(0, |m| m.1);
        let left = match span.id {
            11 | 22 => {
                assert_eq!(vertices.len(), 4, "renderer replaces the whole body");
                if span.id == 11 {
                    assert_eq!(object >> 32, Game::MOTION_OBJECT >> 32);
                }
                Some(vertices.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min))
            }
            44 => {
                assert_eq!(vertices.len(), 32, "eight beam faces");
                assert_eq!(object, 0, "neither beam inherits rigid owner motion");
                None
            }
            55 => {
                assert!(
                    !additive.is_empty(),
                    "the eyes still use their additive pass"
                );
                None
            }
            _ => None,
        };
        bodies.push((span.id, left));
    }
    bodies
}

#[test]
#[ignore = "daily"]
fn declared_and_living_bodies_share_the_owners_draw_order() {
    with_scene(
        "declared_and_living_bodies_share_the_owners_draw_order",
        |game, events| {
            game.options.execution_role = ExecutionRole::IntegratedServer;
            game.build_registries();
            game.set_allow_commands(true);
            prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
            let summon = |game: &mut Game<'_>, command| {
                assert!(game.as_console(|g| g.run_command(command)), "{command}");
            };
            let declare = |game: &mut Game<'_>, kind: &str, x| {
                let slot = general_type_catalog().slot(kind).unwrap();
                game.spawn_fresh_general_row(slot, [x, 64., 6.], [0.; 3], [0.; 2])
                    .unwrap()
            };
            let a = declare(game, "order:body", 1.);
            summon(game, "summon cow 2.0 64 6.0 {NoAI:1b}");
            let cow = game.mobs[0].id;
            declare(game, "order:unpainted", 3.);
            let canceled = declare(game, "order:cancel", 4.);
            summon(game, "summon end_crystal 5 64 6");
            game.crystals[0].beam = Some([5, 70, 6]);
            let b = declare(game, "order:body", 6.);
            let removed = declare(game, "order:body", 6.5);
            summon(game, "summon ender_dragon 7 70 6");
            game.choose_test_healing_crystal();
            declare(game, "order:body", 10000.);
            let c = declare(game, "order:body", 8.);
            summon(game, "summon tnt 9 64 6 {fuse:3000}");
            // Its row stays in the list until the next sweep, but must stop drawing now.
            assert!(game.entity_discard(game.entity(removed).unwrap()));
            game.options.execution_role = ExecutionRole::Client;
            assert_eq!(
                frame(game),
                [
                    (11, Some(1.)),
                    (22, Some(2.)),
                    (33, None),
                    (44, None),
                    (11, Some(6.)),
                    (55, None),
                    (44, None),
                    (11, Some(8.)),
                    (66, None),
                ]
            );
            assert_eq!(
                *events.lock().unwrap(),
                [
                    ("pre", a),
                    ("body", a),
                    ("post", a),
                    ("living", cow),
                    ("pre", canceled),
                    ("pre", b),
                    ("body", b),
                    ("post", b),
                    ("pre", c),
                    ("body", c),
                    ("post", c),
                ]
            );
        },
    );
}

fn tracked(game: &mut Game<'_>, id: i32, x: f64) {
    let spawn = general_entity::Message::Spawn(general_entity::Spawn {
        id,
        uuid: id as u128,
        kind: "order:body".into(),
        position: [x, 64., 6.],
        velocity: [0.; 3],
        yaw: 0.,
        pitch: 0.,
    });
    game.handle_packet(C::CustomPayload(CustomPayload {
        channel: general_entity::CHANNEL.into(),
        data: general_entity::encode(&spawn).unwrap(),
    }))
    .unwrap();
}

fn snapshot(game: &mut Game<'_>, id: u32) {
    game.handle_packet(C::CustomPayload(CustomPayload {
        channel: attachment_sync::CHANNEL.into(),
        data: attachment_sync::encode(&attachment_sync::Message {
            holder: mod_api::Holder::Entity(id),
            replace: true,
            changes: Vec::new(),
        })
        .unwrap(),
    }))
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn tracked_bodies_keep_spawn_order_until_destroyed() {
    with_scene(
        "tracked_bodies_keep_spawn_order_until_destroyed",
        |game, _| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "DrawOrder").unwrap();
            let cow = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:cow")
                .unwrap();
            let add_cow = |game: &mut Game<'_>, id: i32, x| {
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id,
                    uuid: id as u128,
                    kind: cow,
                    position: [x, 64., 6.],
                    velocity: [0.; 3],
                    yaw: 0,
                    pitch: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
            };
            // Unlike spawn order, neither id order nor the order of the snapshots
            // puts the first general entity before the cow.
            tracked(game, 90, 1.);
            add_cow(game, 20, 2.);
            snapshot(game, 3);
            tracked(game, 3, 3.);
            add_cow(game, 50, 4.);
            let survivors = [(22, Some(2.)), (11, Some(3.)), (22, Some(4.))];
            assert_eq!(frame(game), survivors);
            snapshot(game, 90);
            assert_eq!(
                frame(game),
                [(11, Some(1.)), survivors[0], survivors[1], survivors[2]]
            );
            game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![90] }))
                .unwrap();
            assert_eq!(frame(game), survivors);
            tracked(game, 90, 5.);
            assert_eq!(
                frame(game),
                survivors,
                "the former lifetime's snapshot is gone"
            );
            snapshot(game, 90);
            assert_eq!(
                frame(game),
                [survivors[0], survivors[1], survivors[2], (11, Some(5.))]
            );
            // A direct removal retires the tracked row as well as the vanilla id.
            game.remove_entity(90);
            snapshot(game, 90);
            tracked(game, 90, 6.);
            // A declared type admitted via AddEntity has a resident row instead.
            game.spawn_entity(81, 81, "order:body", [7., 64., 6.], [0.; 3]);
            assert_eq!(
                frame(game),
                [
                    survivors[0],
                    survivors[1],
                    survivors[2],
                    (11, Some(6.)),
                    (11, Some(7.))
                ]
            );
            // AddEntity can replace a live id without a preceding RemoveEntities.
            add_cow(game, 3, 7.5);
            assert_eq!(
                frame(game),
                [
                    survivors[0],
                    survivors[2],
                    (11, Some(6.)),
                    (11, Some(7.)),
                    (22, Some(7.5))
                ]
            );
            game.handle_packet(C::RemoveEntities(play::RemoveEntities {
                ids: vec![90, 81, 3],
            }))
            .unwrap();
            assert_eq!(frame(game), [survivors[0], survivors[2]]);
            game.spawn_entity(81, 81, "order:body", [8., 64., 6.], [0.; 3]);
            assert_eq!(frame(game), [survivors[0], survivors[2], (11, Some(8.))]);
        },
    );
}
