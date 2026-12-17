//! Rebuilding the HUD at most 120 times a second: at 2000 fps the HUD is laid out and painted
//! again every half millisecond, with the CPU caches cold from the world render in between, and
//! the batch it makes is the same each time.
use super::{Game, Screen};
use horizon_client::hud::HudBatch;
use std::time::{Duration, Instant};

/// The longest a HUD batch stands in for a fresh one.
const REBUILD_INTERVAL: Duration = Duration::from_micros(8_333);

/// What a built batch held, to tell it from one a frame has since changed.
#[derive(Clone, Copy, PartialEq, Eq)]
struct BatchKey {
    font_epoch: u64,
    size: [u32; 2],
    vertices: usize,
    blends: usize,
}

impl BatchKey {
    fn new(size: [u32; 2], held: &HudBatch, font_epoch: u64) -> Self {
        Self {
            font_epoch,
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
        built == held && now.saturating_duration_since(at) + frame <= REBUILD_INTERVAL
    }

    fn record(&mut self, key: Option<BatchKey>) {
        // Both the frame interval and the age start at the request, not after HUD layout.
        self.built = self.last_request.zip(key);
    }
}

impl Game<'_> {
    /// `hud` is the batch of the last frame. Reuses it when the frame may, leaving only what
    /// this frame adds (the patches below it are drained again).
    pub(super) fn reuse_hud(&mut self, hud: &mut HudBatch, size: [u32; 2]) -> bool {
        let key = BatchKey::new(size, hud, self.gui.atlas.font.epoch());
        let reuse = self.hud_throttle.may_reuse(Instant::now(), key)
            && self.frame_drawn
            && self.hud_reusable();
        if reuse {
            // The geometry can wait, but the clock's delta is replaced every frame.
            self.advance_spyglass();
            // Uploaded with the frame that built them.
            hud.patches.clear();
        }
        reuse
    }

    /// Records that `hud` was just built.
    pub(super) fn hud_built(&mut self, hud: &HudBatch, size: [u32; 2], cacheable: bool) {
        let key = (cacheable && self.hud_reusable())
            .then(|| BatchKey::new(size, hud, self.gui.atlas.font.epoch()));
        self.hud_throttle.record(key);
    }

    /// Whether the HUD may be held over: playing in a world with nothing in front of it, no
    /// capture taking its frames, and no mod drawing into it each frame.
    fn hud_reusable(&self) -> bool {
        use mod_api::{
            __private::{has_part_hook, listened},
            HookId,
        };
        self.screen == Screen::Playing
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
            && self.book.is_none()
            && self.sign_edit.is_none()
            && self.screenshot_sequence.is_none()
            && self.export.is_none()
            && !horizon_client::gui_layers::order().has_mod_layers()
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
            && !has_part_hook(HookId::ItemBar)
            && !has_part_hook(HookId::ItemDecorations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELD: BatchKey = BatchKey {
        size: [4, 4],
        font_epoch: 7,
        vertices: 12,
        blends: 1,
    };

    /// A throttle that built at `start`, then was asked for frames `frame` apart for a second:
    /// how often each frame rebuilt, and the longest the batch stood.
    fn run(frame: Duration) -> (usize, Duration) {
        let start = Instant::now();
        let mut throttle = HudThrottle::default();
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
    fn a_new_size_rebuilds_the_hud() {
        let now = Instant::now();
        let mut throttle = HudThrottle::default();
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

    #[test]
    fn a_font_reset_invalidates_cached_glyphs() {
        let now = Instant::now();
        let mut throttle = HudThrottle::default();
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
        throttle.may_reuse(requested, HELD);
        throttle.record(Some(HELD));
        assert!(!throttle.may_reuse(finished + Duration::from_micros(944), HELD));
    }
}
