//! PNG encoding follows the owning-thread screenshot hook, never the frame thread.
use super::Game;
use horizon_client::gfx::{PendingScreenshot, ScreenshotSave};
use horizon_client::text::Text;
use std::path::PathBuf;

pub struct ScreenshotWrite {
    save: ScreenshotSave,
    message: Option<Text>,
    chat: bool,
}

impl ScreenshotWrite {
    pub(super) fn start(
        pending: PendingScreenshot,
        destination: Option<(PathBuf, String)>,
        message: Option<Text>,
        chat: bool,
    ) -> Self {
        Self {
            save: pending.save_background(destination),
            message,
            chat,
        }
    }
}

impl Game<'_> {
    pub(super) fn poll_screenshot_writes(&mut self) {
        let mut index = 0;
        while index < self.ui.screenshot_writes.len() {
            let Some((path, result)) = self.ui.screenshot_writes[index].save.try_complete() else {
                index += 1;
                continue;
            };
            let write = self.ui.screenshot_writes.remove(index);
            if write.chat {
                self.ui
                    .screenshot_messages
                    .retain(|path| *path != write.save.original);
                // A shot with an HDR copy gets the line linking both here, as `finish_screenshot`'s
                // message: its signature is a mod point's.
                let message = write.message.or_else(|| {
                    let hdr = result.as_ref().ok()?.hdr_path.as_deref()?;
                    Some(super::chat::screenshot_saved_line(&path, Some(hdr)))
                });
                self.ui.screenshot_messages.insert(0, path);
                let result = result.map(|saved| saved.size);
                self.finish_screenshot(&result, message);
            } else if let Err(error) = result {
                log::warn!("Horizon: couldn't save the world icon: {error}");
            }
        }
    }

    /// After a frame: poll the writers, then take a finished readback to
    /// `save_screenshot` (or report it failed), answering a control capture
    /// that asked for it. The closing-save redraw runs this too, so a
    /// screenshot accepted while the save is up still completes instead of
    /// waiting for a normal redraw that a quit never reaches.
    pub(super) fn complete_screenshot_result(&mut self) {
        self.poll_screenshot_writes();
        let mut consumed = !self.ui.screenshot_messages.is_empty();
        let finished = self
            .renderer
            .as_mut()
            .and_then(|r| r.screenshot_result.take())
            .and_then(|result| match result {
                Ok(pending) => self.save_screenshot(pending),
                Err(error) => {
                    let result = Err(error);
                    self.finish_screenshot(&result, None);
                    Some(result)
                }
            });
        if let Some(result) = &finished
            && let Some(pending) = self.pending_screenshot.take()
        {
            let _ = pending.reply.send(
                match result {
                    Ok([w, h]) if self.options.agent_session.is_some() => {
                        // Control readback finishes in the draw that took it, before the
                        // render counter advances. PNG writers for background shots are separate.
                        serde_json::json!({"ok":true, "width":w, "height":h,
                            "frame":self.frames+1, "widget_frame":horizon_client::widgets::generation(),
                            "tick":self.ticks, "input_seq":self.input_trace.events()})
                    }
                    Ok([w, h]) => {
                        serde_json::json!({ "ok": true, "width": w, "height": h })
                    }
                    Err(e) => serde_json::json!({ "error": e }),
                }
                .to_string(),
            );
            consumed = true;
        }
        // A result nobody asked for was the world icon's
        // (`tick_world_icon`): a failure tries again a second later, as
        // `tryTakeScreenshotIfNeeded` does.
        if !consumed && let Some(Err(error)) = finished {
            log::warn!("Horizon: couldn't save the world icon: {error}");
        }
    }

    /// A capture — a user screenshot or the world icon — is being
    /// written, being read back, read back untaken, or queued on a
    /// renderer that can still draw the frame that takes it: nothing the
    /// exit may drop while any of it is in flight (see
    /// `poll_closing_save`'s quit). A request merely queued on a
    /// suspended renderer does not count: a minimised window draws no
    /// frame to take it, so holding the exit for it would spin forever.
    pub(super) fn screenshot_outstanding(&self) -> bool {
        !self.ui.screenshot_writes.is_empty()
            || self
                .renderer
                .as_ref()
                .is_some_and(|r| r.screenshot_blocks_exit())
    }
}
