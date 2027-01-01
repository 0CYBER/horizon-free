//! Splitscreen views that differ in whether they read merged faces don't drop each other's
//! sections every frame (#32532). Prepared resources and a display only.
use crate::game::Game;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use crate::game::native_hooks::particle_count_tests::frame_event_loop;
use crate::game::shader_pack_looks_tests::{frame, install, scene_on, upload};

fn resident(game: &Game<'_>, key: (i32, i32, i32)) -> bool {
    game.renderer.as_ref().unwrap().has_section(key)
}

#[test]
#[ignore = "daily"]
fn views_that_differ_keep_their_sections_until_a_real_change() {
    if run_fresh_cases(
        "game::split::players::decode_loop_tests::views_that_differ_keep_their_sections_until_a_real_change",
        "HORIZON_SPLIT_DECODE_CASE",
        &["1"],
    ) {
        return;
    }
    // P1 reads no merged faces (a material stage, as a ray scene) and merges distant ones;
    // the guest does neither.
    with_client_game(|p1| {
        with_client_game(|guest| {
            guest.options.split_guest = true;
            let event_loop = frame_event_loop();
            let key = scene_on(p1, &event_loop);
            let guest_key = scene_on(guest, &event_loop);
            p1.settings.horizon.simple_distant_chunks = 8;
            p1.apply_settings();
            guest.apply_settings();
            install(p1, false);
            for _ in 0..3 {
                frame(p1);
                frame(guest);
            }

            let turns = |p1: &mut Game<'_>, guest: &mut Game<'_>, when: &str| {
                upload(p1, key);
                upload(guest, guest_key);
                for turn in 0..4 {
                    frame(p1);
                    assert!(resident(p1, key), "{when}: P1's, turn {turn}");
                    frame(guest);
                    assert!(
                        resident(guest, guest_key),
                        "{when}: the guest's, turn {turn}"
                    );
                }
            };
            turns(p1, guest, "with the views differing");

            // A real change: nothing vetoes, so P1 meshes its sections again, once.
            p1.renderer.as_mut().unwrap().drop_shader_packs();
            frame(p1);
            assert!(!resident(p1, key), "P1 can merge again");
            frame(guest);
            turns(p1, guest, "after the change");
        });
    });
}
