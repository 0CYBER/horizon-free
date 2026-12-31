//! Rebuilding the HUD at most 120 times a second: at 2000 fps the HUD is laid out and painted
//! again every half millisecond, with the CPU caches cold from the world render in between, and
//! the batch it makes is the same each time.
use super::{Game, Screen};
use horizon_client::{
    hud::HudBatch,
    widgets::{self, Cursor},
};
use std::time::{Duration, Instant};

/// The longest a HUD batch stands in for a fresh one.
const REBUILD_INTERVAL: Duration = Duration::from_micros(8_333);

/// What a built batch held, to tell it from one a frame has since changed.
#[derive(Clone, Copy, PartialEq, Eq)]
struct BatchKey {
    font_epoch: u64,
    /// Built with the chat screen open: opening or closing it rebuilds.
    chat: bool,
    size: [u32; 2],
    vertices: usize,
    blends: usize,
}

impl BatchKey {
    fn new(size: [u32; 2], held: &HudBatch, font_epoch: u64, chat: bool) -> Self {
        Self {
            font_epoch,
            chat,
            size,
            vertices: held.vertices.len(),
            blends: held.blends.len(),
        }
    }
}

/// When the last HUD was built, and how long frames are taking.
#[derive(Default)]
pub(super) struct HudThrottle {
    built: Option<(Instant, BatchKey)>,
    last_request: Option<Instant>,
    /// The last frame was drawn, so the renderer holds what its HUD uploaded. Kept here and
    /// not read from `Game::frame_drawn`, which the event loop takes back after every frame.
    drawn: bool,
    /// The mouse cursor the built batch's widgets asked for; a reused chat frame asks again.
    cursor: Cursor,
    /// This frame reuses the chat's batch, so it draws no widgets of its own.
    reusing_chat: bool,
    /// The last frame reused the chat's batch.
    held_chat: bool,
    /// The built batch's widgets have become the last frame's (`widgets::end_frame`).
    widgets_ended: bool,
}

impl HudThrottle {
    /// Whether the previous batch may stand in for this frame's. Called once a
    /// frame. A frame reuses it only when the next frame would still come in time to rebuild: a
    /// display running at 144 fps or less rebuilds every frame, as before, and a HUD is never
    /// more than one interval old.
    fn may_reuse(&mut self, now: Instant, held: BatchKey) -> bool {
        let frame = self
            .last_request
            .replace(now)
            .map(|last| now.saturating_duration_since(last));
        let (Some((at, built)), Some(frame)) = (self.built, frame) else {
            return false;
        };
        self.drawn && built == held && now.saturating_duration_since(at) + frame <= REBUILD_INTERVAL
    }

    /// The frame ended: `drawn` is `false` for one the surface refused.
    pub(super) fn frame_ended(&mut self, drawn: bool) {
        self.drawn = drawn;
        self.held_chat = std::mem::take(&mut self.reusing_chat);
    }

    /// Input the open chat answers (typing, clicking, scrolling): the next frame rebuilds.
    pub(super) fn invalidate(&mut self) {
        self.built = None;
    }

    /// Whether the widgets drawn since the last call become the last frame's. A reused chat
    /// frame drew none: the ones its batch was built with stay, for the controller's focus, the
    /// narrator and the control socket.
    pub(super) fn ends_widgets(&mut self) -> bool {
        if self.held_chat && self.widgets_ended {
            return false;
        }
        self.widgets_ended = true;
        true
    }

    fn record(&mut self, key: Option<BatchKey>) {
        self.widgets_ended = false;
        // Both the frame interval and the age start at the request, not after HUD layout.
        self.built = self.last_request.zip(key);
    }
}

impl Game<'_> {
    /// `hud` is the batch of the last frame. Reuses it when the frame may, leaving only what
    /// this frame adds (the patches below it are drained again).
    pub(super) fn reuse_hud(&mut self, hud: &mut HudBatch, size: [u32; 2]) -> bool {
        let chat = self.screen == Screen::Chat;
        let key = BatchKey::new(size, hud, self.gui.atlas.font.epoch(), chat);
        let reuse = self.hud_throttle.may_reuse(Instant::now(), key) && self.hud_reusable();
        if reuse {
            // The geometry can wait, but the clock's delta is replaced every frame.
            self.advance_spyglass();
            // Uploaded with the frame that built them.
            hud.patches.clear();
            if chat {
                widgets::request_cursor(self.hud_throttle.cursor);
            }
        }
        self.hud_throttle.reusing_chat = reuse && chat;
        reuse
    }

    /// Records that `hud` was just built.
    pub(super) fn hud_built(&mut self, hud: &HudBatch, size: [u32; 2], cacheable: bool) {
        let chat = self.screen == Screen::Chat;
        let key = (cacheable && self.hud_reusable())
            .then(|| BatchKey::new(size, hud, self.gui.atlas.font.epoch(), chat));
        self.hud_throttle.cursor = widgets::requested_cursor();
        self.hud_throttle.record(key);
    }

    /// Whether the open chat may be held over: no mod that is on draws into the screen or its
    /// tooltips. `listened` also counts mods that are off, such as the built-in ones a player
    /// has not turned on, and those are never called.
    fn chat_reusable(&self) -> bool {
        use mod_api::{__private::enabled_listened, HookId};
        self.screen == Screen::Chat
            && ![
                HookId::ScreenRenderPre,
                HookId::ScreenRenderBackground,
                HookId::ScreenRenderForeground,
                HookId::ScreenRenderPost,
                HookId::ScreenWidgets,
                HookId::ScreenControls,
                HookId::ComponentHover,
                HookId::RenderTooltipPre,
                HookId::RenderTooltipTransform,
                HookId::RenderTooltipTexture,
            ]
            .into_iter()
            .any(enabled_listened)
    }

    /// Whether the HUD may be held over: playing in a world with nothing but the chat in front of
    /// it, no capture taking its frames, and no mod drawing into it each frame.
    pub(in crate::game) fn hud_reusable(&self) -> bool {
        use mod_api::{__private::listened, HookId};
        (self.screen == Screen::Playing || self.chat_reusable())
            && self.title.is_none()
            && self.player.is_some()
            && !self.ui.hide_gui
            && !self.replay.playing()
            && !self.dialog_open()
            && !self.remote_screen_up()
            && self.server_packs.prompt.is_none()
            && self.code_of_conduct.is_none()
            && self.command_prompt.is_none()
            && self.link_prompt.is_none()
            && !self.session_joins.asking()
            && self.book.is_none()
            && self.sign_edit.is_none()
            && self.screenshot_sequence.is_none()
            && self.export.is_none()
            && !horizon_client::gui_layers::order().has_mod_layers()
            // `camera_overlay_pre` is asked about the spyglass every frame it is drawn.
            && !(listened(HookId::CameraOverlayPre) && self.scoping())
            && ![
                HookId::GuiLayerPre,
                HookId::GuiLayerDraw,
                HookId::GuiLayerPost,
                HookId::GuiRenderPost,
                HookId::RenderGuiPre,
                HookId::RenderGuiPost,
                HookId::HealthHud,
                HookId::HeartBlink,
                HookId::HotbarAttackIndicatorProgress,
            ]
            .into_iter()
            .any(listened)
            // Item-scoped subscriptions are dispatched through a separate table.
            && self.item_draw_is_steady()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use winit::keyboard::KeyCode;

    const HELD: BatchKey = BatchKey {
        size: [4, 4],
        font_epoch: 7,
        chat: false,
        vertices: 12,
        blends: 1,
    };

    /// A throttle that built at `start`, then was asked for frames `frame` apart for a second:
    /// how often each frame rebuilt, and the longest the batch stood.
    fn run(frame: Duration) -> (usize, Duration) {
        let start = Instant::now();
        let mut throttle = HudThrottle::default();
        throttle.frame_ended(true);
        let (mut rebuilds, mut oldest, mut built_at) = (0, Duration::ZERO, start);
        let mut now = start;
        throttle.may_reuse(now, HELD);
        throttle.record(Some(HELD));
        while now < start + Duration::from_secs(1) {
            now += frame;
            oldest = oldest.max(now - built_at);
            if !throttle.may_reuse(now, HELD) {
                rebuilds += 1;
                built_at = now;
                throttle.record(Some(HELD));
            }
        }
        (rebuilds, oldest)
    }

    #[test]
    fn two_thousand_fps_rebuilds_the_hud_about_120_times_a_second() {
        let (rebuilds, oldest) = run(Duration::from_micros(500));
        assert!((110..=130).contains(&rebuilds), "{rebuilds} rebuilds");
        assert!(oldest <= Duration::from_micros(8_400), "{oldest:?} old");
    }

    #[test]
    fn a_144_fps_display_rebuilds_the_hud_every_frame() {
        let (rebuilds, _) = run(Duration::from_micros(6_944));
        assert_eq!(rebuilds, 1_000_000_usize.div_ceil(6_944));
    }

    #[test]
    fn a_refused_frame_rebuilds_the_hud() {
        let now = Instant::now();
        let mut throttle = HudThrottle::default();
        throttle.may_reuse(now, HELD);
        throttle.record(Some(HELD));
        throttle.frame_ended(false);
        assert!(!throttle.may_reuse(now + Duration::from_micros(500), HELD));
    }

    #[test]
    fn a_new_size_rebuilds_the_hud() {
        let now = Instant::now();
        let mut throttle = HudThrottle::default();
        throttle.frame_ended(true);
        throttle.may_reuse(now, HELD);
        throttle.record(Some(HELD));
        let next = now + Duration::from_micros(500);
        assert!(!throttle.may_reuse(
            next,
            BatchKey {
                size: [8, 8],
                ..HELD
            }
        ));
    }

    /// A throttle that just built `HELD`, and a time a 2000 fps frame later.
    fn just_built() -> (HudThrottle, Instant) {
        let now = Instant::now();
        let mut throttle = HudThrottle::default();
        throttle.frame_ended(true);
        throttle.may_reuse(now, HELD);
        throttle.record(Some(HELD));
        (throttle, now + Duration::from_micros(500))
    }

    #[test]
    fn opening_the_chat_rebuilds_the_hud() {
        let (mut throttle, next) = just_built();
        assert!(!throttle.may_reuse(next, BatchKey { chat: true, ..HELD }));
    }

    #[test]
    fn input_rebuilds_the_open_chat_on_the_next_frame() {
        let (mut throttle, next) = just_built();
        assert!(throttle.may_reuse(next, HELD));
        throttle.invalidate();
        assert!(!throttle.may_reuse(next + Duration::from_micros(500), HELD));
    }

    #[test]
    fn a_reused_chat_frame_keeps_the_built_frames_widgets() {
        let (mut throttle, _) = just_built();
        throttle.frame_ended(true);
        assert!(throttle.ends_widgets(), "the build's widgets");
        throttle.reusing_chat = true;
        throttle.frame_ended(true);
        assert!(!throttle.ends_widgets(), "a reused frame drew none");
        // A frame that went round the HUD (a loading overlay) drew over the chat.
        throttle.frame_ended(true);
        assert!(throttle.ends_widgets());
        // Built and reused between two calls: the build's widgets still count.
        throttle.record(Some(HELD));
        throttle.reusing_chat = true;
        throttle.frame_ended(true);
        assert!(throttle.ends_widgets());
    }

    #[test]
    fn a_font_reset_invalidates_cached_glyphs() {
        let now = Instant::now();
        let mut throttle = HudThrottle::default();
        throttle.frame_ended(true);
        throttle.may_reuse(now, HELD);
        throttle.record(Some(HELD));
        let next = now + Duration::from_micros(500);
        assert!(!throttle.may_reuse(
            next,
            BatchKey {
                font_epoch: 8,
                ..HELD
            }
        ));
    }

    #[test]
    fn a_slow_build_does_not_shift_the_144_fps_boundary() {
        let finished = Instant::now();
        let requested = finished - Duration::from_micros(6_000);
        let mut throttle = HudThrottle::default();
        throttle.frame_ended(true);
        throttle.may_reuse(requested, HELD);
        throttle.record(Some(HELD));
        assert!(!throttle.may_reuse(finished + Duration::from_micros(944), HELD));
    }

    /// The control socket, an input method and the pad's keyboard type without a window event.
    #[test]
    #[ignore = "daily"]
    fn text_typed_without_a_window_event_rebuilds_the_open_chat() {
        with_client_game(|game| {
            game.screen = Screen::Chat;
            type Edit = fn(&mut Game<'_>);
            let edits: [(&str, Edit); 3] = [
                ("text", |game| game.chat_type("a")),
                ("key", |game| game.chat_key_code(KeyCode::ArrowLeft, None)),
                ("shortcut", |game| {
                    game.chat_shortcut(horizon_client::clipboard::EditShortcut::SelectAll);
                }),
            ];
            for (name, edit) in edits {
                let (throttle, next) = just_built();
                game.hud_throttle = throttle;
                assert!(
                    game.hud_throttle.may_reuse(next, HELD),
                    "{name}: held before"
                );
                edit(game);
                let after = next + Duration::from_micros(500);
                assert!(!game.hud_throttle.may_reuse(after, HELD), "{name}");
            }
        });
    }

    struct DrawsOnScreens;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DrawsOnScreens {
        fn screen_render_foreground(
            &self,
            _: &dyn mod_api::ClientHost,
            _: &mut mod_api::ScreenRenderForegroundEvent<'_>,
        ) {
        }
    }

    /// A built-in mod that is off stays installed; only one that is on can draw over the chat.
    #[test]
    #[ignore = "daily"]
    fn only_a_mod_that_is_on_stops_the_open_chat_from_being_held() {
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("draws", Box::new(DrawsOnScreens))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let at = horizon_core::geometry::Vec3::ZERO;
                let player = crate::game::PlayerMotion::new(game.motion, at);
                game.player = Some(player.unwrap());
                game.screen = Screen::Chat;
                assert!(!game.hud_reusable(), "on");
                assert!(mod_api::__private::set_mod_enabled("draws", false));
                assert!(game.hud_reusable(), "off");
            });
        });
    }
}
