//! `Entity.load` reads `Glowing` for every entity, not only for mobs.
use crate::game::{
    Game,
    boats::{Boat, Status},
};
use horizon_client::{chunk::Chunk, lan::entity::States};
use horizon_core::{geometry::Vec3, nbt::Tag};
use horizon_protocol::entity_data::Value;
use mod_api::{ClientHost, EntityOutlineEvent, Hooks, ModEntry, RenderNonLivingPostEvent};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const KINDS: [&str; 6] = [
    "armor_stand",
    "oak_boat",
    "minecart",
    "arrow",
    "tnt",
    "falling_block",
];

/// Each summoned entity's kind and whether its clients are sent shared flag 6.
fn glowing(game: &mut Game<'_>) -> Vec<(String, bool)> {
    let mut states = States::default();
    game.lan_object_states(&mut states, false, 0);
    game.lan_entity_uuids(&mut states);
    states
        .as_slice()
        .iter()
        .filter(|e| {
            KINDS
                .iter()
                .any(|k| e.kind.strip_prefix("minecraft:") == Some(k))
        })
        .map(|e| {
            let flag = e.meta.iter().any(|(index, _, value)| {
                *index == 0 && matches!(value, Value::Byte(f) if f & 0x40 != 0)
            });
            (e.kind.to_string(), flag)
        })
        .collect()
}

/// Runs `command`, which has to succeed.
fn run(game: &mut Game<'_>, command: &str) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    let said: Vec<_> = said.iter().map(horizon_client::text::Text::plain).collect();
    assert!(ok, "{command}: {said:?}");
}

#[test]
#[ignore = "daily"]
fn an_entity_tagged_glowing_sends_shared_flag_6() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.reset_entity_residency();
        for (i, kind) in KINDS.iter().enumerate() {
            let at = i + 1;
            run(
                game,
                &format!("summon {kind} {at}.5 100 4.5 {{Glowing:1b,NoGravity:1b}}"),
            );
        }
        let tagged = glowing(game);
        assert_eq!(tagged.len(), KINDS.len(), "{tagged:?}");
        assert!(tagged.iter().all(|(_, flag)| *flag), "{tagged:?}");

        // `getBooleanOr` reads a number's low byte: 256 is false.
        run(
            game,
            "execute as @e[type=!player] run data merge entity @s {Glowing:256}",
        );
        let cleared = glowing(game);
        assert!(cleared.iter().all(|(_, flag)| !flag), "{cleared:?}");
    });
}

#[test]
#[ignore = "daily"]
fn a_glowing_boat_draws_its_outline() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let camera = glam::DVec3::new(0.0, 65.0, 0.0);
        let at = Vec3::new(0.0, 64.0, 5.0);
        game.boats.push(Boat::new(100, "oak".into(), at, 0.0));
        let outlined = |game: &mut Game<'_>| {
            game.glowing_vertices.borrow_mut().clear();
            game.prepare_entity_culling(camera);
            game.entity_geometry(camera, 1.0, None, Vec::new(), &mut Vec::new());
            !game.glowing_vertices.borrow().is_empty()
        };
        assert!(!outlined(game));
        let tag = Tag::Compound([("Glowing".into(), Tag::Byte(1))].into_iter().collect());
        game.remember_tags(100, &tag);
        assert!(outlined(game));
    });
}

/// The vertices of the frame's entity outlines, seen from just south of the entities.
fn outline_vertices(game: &mut Game<'_>) -> usize {
    let camera = glam::DVec3::new(0.0, 65.0, 0.0);
    game.glowing_vertices.borrow_mut().clear();
    game.prepare_entity_culling(camera);
    game.entity_geometry(camera, 1.0, None, Vec::new(), &mut Vec::new());
    game.glowing_vertices.borrow().len()
}

/// A world of the window's own, with no server between it and its entities.
fn own_world(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.reset_entity_residency();
}

#[test]
#[ignore = "daily"]
fn entities_that_keep_their_own_compound_draw_outlines_without_a_server() {
    for (kind, data) in [
        ("falling_block", "Time:-10000"),
        (
            "ominous_item_spawner",
            "item:{id:\"minecraft:diamond\",count:1}",
        ),
    ] {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            own_world(game);
            run(
                game,
                &format!("summon {kind} 0.5 64 5.5 {{Glowing:1b,NoGravity:1b,{data}}}"),
            );
            assert!(outline_vertices(game) > 0, "{kind}");
        });
    }
}

#[test]
#[ignore = "daily"]
fn an_outline_leaves_out_water_masks_flames_and_beams() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        own_world(game);
        let tag = Tag::Compound([("Glowing".into(), Tag::Byte(1))].into_iter().collect());
        let at = Vec3::new(0.0, 64.0, 5.0);
        game.boats.push(Boat::new(100, "oak".into(), at, 0.0));
        game.remember_tags(100, &tag);
        let afloat = outline_vertices(game);
        // Under water a boat draws no water mask.
        game.boats.for_each_mut(|b| b.status = Status::UnderWater);
        assert_eq!(afloat, outline_vertices(game), "the water mask");
        game.boats.clear();

        run(game, "summon trident 0.5 64 5.5 {Glowing:1b,NoGravity:1b}");
        let cold = outline_vertices(game);
        assert!(cold > 0);
        game.tridents.for_each_mut(|t| t.fire_ticks = 100);
        assert_eq!(cold, outline_vertices(game), "the flames");
        game.tridents.clear();

        run(game, "summon end_crystal 0.5 64 5.5 {Glowing:1b}");
        let alone = outline_vertices(game);
        assert!(alone > 0);
        for c in game.crystals.iter_mut() {
            c.beam = Some([0, 70, 5]);
        }
        assert_eq!(alone, outline_vertices(game), "the beam");
    });
}

/// Draws a quad after each entity, and counts how often it is asked for a trident's outline.
#[derive(Default)]
struct AfterDraw {
    trident: Arc<AtomicUsize>,
}

#[mod_api::__subscriptions]
impl Hooks for AfterDraw {
    fn render_non_living_post(&self, _: &dyn ClientHost, event: &mut RenderNonLivingPostEvent<'_>) {
        let corners = [
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        assert!(
            event
                .draw
                .quad("block/stone", corners, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF)
        );
    }
    fn entity_outline(&self, _: &dyn ClientHost, event: &mut EntityOutlineEvent<'_>) {
        if event.kind == "minecraft:trident" {
            self.trident.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[test]
#[ignore = "daily"]
fn what_a_mod_draws_after_a_glowing_entity_is_outlined_with_it() {
    let asked = Arc::new(AtomicUsize::new(0));
    let listener = AfterDraw {
        trident: asked.clone(),
    };
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        own_world(game);
        // A minecart's drawer marks nothing itself; a trident's does.
        run(game, "summon minecart 0.5 64 5.5 {Glowing:1b,NoGravity:1b}");
        let alone = outline_vertices(game);
        assert!(alone > 0);
        let mods = vec![ModEntry::new("after", Box::new(listener))].into();
        mod_platform::testing::with_mods(mods, || {
            assert!(outline_vertices(game) > alone);
            run(game, "summon trident 1.5 64 5.5 {Glowing:1b,NoGravity:1b}");
            outline_vertices(game);
        });
        assert_eq!(asked.load(Ordering::Relaxed), 1, "asked once a frame");
    });
}

#[test]
#[ignore = "daily"]
fn a_trident_only_the_ray_scene_sees_has_no_camera_outline() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        own_world(game);
        run(game, "summon trident 0.5 64 5.5 {Glowing:1b,NoGravity:1b}");
        let trident = &game.tridents[0];
        let at = [trident.position.x, trident.position.y, trident.position.z];
        for (seen, outlined) in [(true, true), (false, false)] {
            game.glowing_vertices.borrow_mut().clear();
            let mut out = Vec::new();
            game.draw_tridents(glam::DVec3::new(0.5, 65.0, 0.0))(
                trident,
                at,
                seen,
                Some(0xFF_FFFF),
                &mut out,
            );
            assert_eq!(
                !game.glowing_vertices.borrow().is_empty(),
                outlined,
                "{seen}"
            );
        }
    });
}
