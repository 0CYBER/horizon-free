//! Stack-only GUI metrics and physical-to-GUI pointer projection.

/// Stack-only GUI metrics computed without allocating a scratch [`HudBatch`].
#[derive(Clone, Copy)]
pub(super) struct GuiMetrics {
    /// Window extent in the same units as the pointer, not necessarily the framebuffer.
    pub(super) screen: [u32; 2],
    pub(super) gui: horizon_client_input::window::GuiSize,
    pub(super) scale: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

/// The physical pointer and its projection. Keep both through resize and drag; only
/// the existing widget and mod interfaces take single-precision coordinates.
#[derive(Clone, Copy, Default)]
pub(super) struct GuiPointer {
    pub(super) physical: Option<winit::dpi::PhysicalPosition<f64>>,
    pub(super) position: (f64, f64),
}

impl From<(f32, f32)> for GuiPointer {
    fn from((x, y): (f32, f32)) -> Self {
        Self {
            physical: None,
            position: (x.into(), y.into()),
        }
    }
}

impl GuiPointer {
    /// Drawing uses a pixel, truncated toward zero even outside the window.
    pub(super) fn pixel_i32(self) -> (i32, i32) {
        // Gui.extractRenderState casts each scaled double to int.
        (self.position.0 as i32, self.position.1 as i32)
    }

    pub(super) fn pixel(self) -> (f32, f32) {
        let (x, y) = self.pixel_i32();
        (x as f32, y as f32)
    }

    /// Keep a point just inside a half-open widget from rounding onto its far edge.
    pub(super) fn input(self) -> (f32, f32) {
        let narrow = |v: f64| {
            let f = v as f32;
            if f.fract() == 0.0 && f64::from(f) > v {
                f.next_down()
            } else {
                f
            }
        };
        (narrow(self.position.0), narrow(self.position.1))
    }
}

impl GuiMetrics {
    /// `MouseHandler.getScaledXPos` / `getScaledYPos`. winit reports physical positions,
    /// so use the physical window extent too: no second DPI conversion. The GUI size
    /// comes separately from the framebuffer, rounded up by `Window.setGuiScale`.
    pub(super) fn project(self, point: winit::dpi::PhysicalPosition<f64>) -> GuiPointer {
        use horizon_client_input::window::scaled_pos;
        let [w, h] = self.gui.size;
        let [sw, sh] = self.screen;
        GuiPointer {
            physical: Some(point),
            position: (
                scaled_pos(point.x, w as i32, sw as i32),
                scaled_pos(point.y, h as i32, sh as i32),
            ),
        }
    }

    /// Scale the movement itself, even when both ends round to the same widget point.
    pub(super) fn drag_delta(self, previous: GuiPointer, current: GuiPointer) -> [f32; 2] {
        // MouseHandler.handleAccumulatedMovement projects the delta before dispatch.
        let (dx, dy) = match (previous.physical, current.physical) {
            (Some(from), Some(to)) => self.project((to.x - from.x, to.y - from.y).into()).position,
            _ => (
                current.position.0 - previous.position.0,
                current.position.1 - previous.position.1,
            ),
        };
        [dx as f32, dy as f32]
    }

    /// Controller and control-socket points already name GUI pixels. Send the inverse
    /// through winit, keeping an exact edge on that edge's inclusive side after division.
    pub(super) fn window_position(self, (x, y): (f32, f32)) -> winit::dpi::PhysicalPosition<f64> {
        use horizon_client_input::window::scaled_pos;
        let axis = |v: f32, i: usize| {
            let gui = self.gui.size[i] as i32;
            let screen = self.screen[i] as i32;
            let pos = scaled_pos(f64::from(v), screen, gui);
            if scaled_pos(pos, gui, screen) < f64::from(v) {
                pos.next_up()
            } else {
                pos
            }
        };
        winit::dpi::PhysicalPosition::new(axis(x, 0), axis(y, 1))
    }
}
