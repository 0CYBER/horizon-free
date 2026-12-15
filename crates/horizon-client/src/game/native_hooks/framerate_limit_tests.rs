#![cfg(test)]
//! `framerate_limit` v2: a listening mod may raise or lower the frame rate limit (capped at
//! 260, unlimited), set `0` to skip rendering and presenting a frame while pacing the loop at
//! 10 fps, or leave negative values to keep Horizon's own limit.

use crate::game::{execution_role::ExecutionRole, native_entity_refs::tests::with_game};
use mod_api::{ClientHost, FramerateLimitEvent, Hooks, ModEntry};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex};

struct FrameLimiter(Arc<Mutex<Vec<i32>>>, Option<i32>);

#[mod_api::__subscriptions]
impl Hooks for FrameLimiter {
    fn framerate_limit(&self, _: &dyn ClientHost, event: &mut FramerateLimitEvent) {
        self.0.lock().unwrap().push(event.limit);
        if let Some(answer) = self.1 {
            event.limit = answer;
        }
    }
}

fn with_limiter(answer: Option<i32>, check: impl FnOnce(&mut crate::game::Game<'_>)) -> Vec<i32> {
    let seen = Arc::default();
    let mods: mod_api::Mods = vec![ModEntry::new(
        "frame_limiter",
        Box::new(FrameLimiter(Arc::clone(&seen), answer)),
    )]
    .into();
    with_mods(mods, || {
        with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            game.settings.max_fps = 30;
            game.focused = true;
            check(game);
        });
    });
    seen.lock().unwrap().clone()
}

/// `FramerateLimitTracker.getFramerateLimit` + `Minecraft.renderFrame`: a mod's answer replaces
/// Horizon's frame rate limit (raising past 30, lowering to 5, capping 1000 at 260, skipping
/// with 0, keeping 30 on negative or untouched), and pacing a skipped frame (`limit_frame(0)`)
/// completes at the 10 fps minimised pace. The draw's answer is kept for pacing and the debug
/// overlay instead of re-asking, and a scripted frame-count run still renders on a `0` answer.
#[test]
#[ignore = "daily"]
fn a_mods_frame_rate_takes_the_games_place() {
    for (answer, expected) in [
        (Some(120), 120),
        (Some(5), 5),
        (Some(1000), 260),
        (Some(0), 0),
        (Some(-1), 30),
        (None, 30),
    ] {
        let seen = with_limiter(answer, |game| {
            assert_eq!(game.framerate_limit(), expected);
        });
        assert_eq!(seen, [30]);
    }

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.options.frames = None;
        game.options.paced_by_split = false;
        game.limit_frame(0);
        assert_eq!(game.limiter.last_framerate_limit(), 10);
    });

    // A `0` answer skips rendering, and the draw's kept answer is what pacing and the debug
    // overlay read back: the listener is not asked again (it would answer 120 here).
    let seen = with_limiter(Some(120), |game| {
        game.framerate_limit_answer = Some(crate::game::options::FrameLimit::plain(0));
        assert_eq!(game.frame_limit_answer(), 0);
        assert!(game.skips_render(game.frame_limit_answer()));
    });
    assert!(seen.is_empty(), "the kept answer was re-asked: {seen:?}");

    // A scripted frame-count run exits after counting rendered frames, so a `0` answer must
    // not skip rendering there or the run would never reach its count.
    let seen = with_limiter(Some(0), |game| {
        assert_eq!(game.framerate_limit(), 0);
        assert!(game.skips_render(0));
        game.options.frames = Some(10);
        assert!(!game.skips_render(0));
        game.options.frames = None;
        game.options.world_frames = Some(10);
        assert!(!game.skips_render(0));
    });
    assert_eq!(seen, [30]);
}
