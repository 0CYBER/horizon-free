use super::*;

impl Game<'_> {
    /// A resource-pack reload is in flight: ask whether the stock overlay may cover the
    /// frame (`canceled` hides it and keeps the world, screen and input live; `draw` is
    /// composited over the normal frame only then).
    pub(in crate::game) fn native_reload_overlay(
        &self,
        progress: f32,
        stage: mod_api::ReloadOverlayStage,
        line: &str,
        draw: &mut HudBatch,
        canceled: &mut bool,
    ) {
        self.fire_reload_overlay(progress, stage, line, draw, canceled);
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        Game,
        native_entity_refs::tests::{run_fresh_cases, with_client_game},
        native_hooks::particle_count_tests::frame_scene,
    };
    use mod_api::{ClientHost, Flow, Hooks, ModEntry, ReloadOverlayEvent, ReloadOverlayStage};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    const MAGENTA: u32 = 0xffff_00ff;

    struct Hider {
        cancel: Arc<AtomicBool>,
        heard: Arc<Mutex<Vec<(f32, ReloadOverlayStage, String)>>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for Hider {
        fn reload_overlay(&self, _: &dyn ClientHost, event: &mut ReloadOverlayEvent<'_>) -> Flow {
            self.heard
                .lock()
                .unwrap()
                .push((event.progress, event.stage, event.line.to_string()));
            let [w, h] = event.draw.size();
            event.draw.fill([0.0, 0.0, w, h], MAGENTA);
            if self.cancel.load(Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_hides_the_reload_overlay_and_keeps_the_frame() {
        let name = concat!(
            module_path!(),
            "::a_mod_hides_the_reload_overlay_and_keeps_the_frame"
        )
        .split_once("::")
        .unwrap()
        .1;
        if run_fresh_cases(name, "HORIZON_RELOAD_OVERLAY_CHILD", &["frames"]) {
            return;
        }
        use mod_api::prelude::ScreensClientHost;

        let cancel = Arc::new(AtomicBool::new(false));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "hider",
            Box::new(Hider {
                cancel: cancel.clone(),
                heard: heard.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let _event_loop = frame_scene(game);
                game.test_pack_reload();

                let frame_has_magenta = |game: &mut Game<'_>| {
                    let mut magenta = false;
                    assert!(
                        game.render_with(|renderer, frame| {
                            magenta = frame.hud.vertices.iter().any(|v| v.color == MAGENTA);
                            renderer.render(frame)
                        })
                        .unwrap()
                    );
                    magenta
                };

                assert!(
                    !frame_has_magenta(game),
                    "a listener that does not cancel shows the stock overlay, discarding its draw"
                );
                assert!(!game.reload_overlay_hidden);
                assert!(
                    ScreensClientHost::reload_overlay_visible(game),
                    "the overlay is up while the listener declines"
                );
                {
                    let heard = heard.lock().unwrap();
                    assert_eq!(heard.len(), 1);
                    assert_eq!(
                        heard[0],
                        (
                            0.0,
                            ReloadOverlayStage::Preparing,
                            "Preparing resources".into()
                        )
                    );
                }

                cancel.store(true, Ordering::Relaxed);
                assert!(
                    frame_has_magenta(game),
                    "a cancelling listener's draw reaches the normal frame"
                );
                assert!(game.reload_overlay_hidden);
                assert!(
                    !ScreensClientHost::reload_overlay_visible(game),
                    "a hidden overlay does not read as showing"
                );
                assert!(game.pack_reload.is_some(), "the reload itself is untouched");

                game.pack_reload = None;
                assert!(!frame_has_magenta(game));
                assert_eq!(heard.lock().unwrap().len(), 2, "no reload, no hook");
            });
        });
    }
}
