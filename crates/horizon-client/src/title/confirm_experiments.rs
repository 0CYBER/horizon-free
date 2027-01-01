//! CreateWorldScreen's `ConfirmExperimentalFeaturesScreen`: the warning that
//! the picked data packs ask for experimental features, with the packs' own
//! flags on a second screen (`DetailsScreen`).
//!
//! Vanilla centres a grid (columns 10 apart, rows 20 apart): the title, the
//! message wrapped to 310, a 100-wide Details button, then Proceed and Back.

use crate::{
    font::Font,
    hud::{HudAtlas, HudBatch},
    text::{Style, Text},
    ui,
    widgets::{ScreenInfo, join_for_narration},
};

/// `ConfirmExperimentalFeaturesScreen.COLUMN_SPACING`.
const COLUMN_SPACING: f32 = 10.0;
/// The footer buttons' width (`Button.defaults`).
const BUTTON: f32 = 150.0;
/// `DETAILS_BUTTON_WIDTH`.
const DETAILS: f32 = 100.0;
/// `MultiLineTextWidget.setMaxWidth(310)`.
const WARNING: f32 = 310.0;
/// The grid's `rowSpacing(20)`.
const ROW_SPACING: f32 = 20.0;
/// `HeaderAndFooterLayout`'s header and footer, and a pack's row in `PackList` (`(9 + 2) * 3`).
const HEADER: f32 = 33.0;
const ENTRY: f32 = 33.0;

/// A press on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    /// The Details button: the packs' flags.
    Details,
    /// `gui.proceed`: apply the pending selection.
    Proceed,
    /// `gui.back` or Escape: leave the selection as it was.
    Back,
}

/// One enabled feature pack, as `DetailsScreen`'s list shows it.
pub struct Entry {
    /// The pack's name, bold.
    pub title: Text,
    /// `selectWorld.experimental.details.entry`'s argument: the flags.
    pub flags: String,
}

/// The screen; `details` shows `DetailsScreen` instead.
pub struct ConfirmExperimentsScreen {
    pub entries: Vec<Entry>,
    /// The selection to apply on Proceed.
    pub pending: Vec<String>,
    pub details: bool,
    in_world: bool,
}
impl ConfirmExperimentsScreen {
    /// `ConfirmExperimentalFeaturesScreen::new`: the picked selection's
    /// feature packs, each with the flags it asks for.
    pub fn new(
        resources: &std::path::Path,
        selected: &[String],
        additional: &[std::sync::Arc<crate::datapack::DataPack>],
    ) -> Self {
        let entries = crate::datapack::feature_repository(resources, additional)
            .into_iter()
            .filter(|p| selected.contains(&p.id))
            .filter(|p| !p.features().is_empty())
            .map(|p| {
                let name = format!("dataPack.{}.name", p.id);
                let title = (if let Some(info) = &p.selection {
                    info.title.clone()
                } else if crate::lang::has(&name) {
                    Text::translate(&name, &[])
                } else {
                    Text::literal(p.id.clone())
                })
                .with_style(&Style {
                    bold: Some(true),
                    ..Style::default()
                });
                let flags = p
                    .features()
                    .iter()
                    .map(|f| {
                        if f.contains(':') {
                            f.clone()
                        } else {
                            format!("minecraft:{f}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                Entry { title, flags }
            })
            .collect();
        Self {
            entries,
            pending: selected.to_vec(),
            details: false,
            in_world: false,
        }
    }
    /// `getNarrationMessage`: the title, then the message; the packs' list only has a title.
    fn narration(&self) -> ScreenInfo {
        let title = |key| Text::translate(key, &[]).plain();
        if self.details {
            return ScreenInfo::new(
                "create_world/experimental_details",
                title("selectWorld.experimental.details.title"),
            );
        }
        ScreenInfo::new(
            "create_world/confirm_experimental",
            join_for_narration(&[&title("selectWorld.experimental.title"), &Self::message()]),
        )
    }
    fn message() -> String {
        crate::lang::get_or(
            "selectWorld.experimental.message",
            "Be careful!\nThis configuration requires features that are still under development. \
             Your world might crash, break, or not work with future updates.",
        )
    }
    /// The message's lines (`MultiLineTextWidget` at 310; the text's own
    /// line breaks kept).
    fn message_lines(font: &Font) -> Vec<Text> {
        Self::message()
            .split('\n')
            .flat_map(|line| {
                font.split_lines(&Text::literal(line.to_owned()), WARNING)
                    .into_iter()
                    .map(|(l, _)| l)
            })
            .collect()
    }
    /// The tops of the grid's rows, the whole block centred (`FrameLayout.alignInRectangle`):
    /// the title, the message of `message` lines, Details, then Proceed and Back.
    fn rows(message: usize, h: f32) -> [f32; 4] {
        let message = message as f32 * 9.0;
        let height = 9.0 + message + 20.0 + 20.0 + 3.0 * ROW_SPACING;
        let title = ((h - height) / 2.0).trunc();
        let text = title + 9.0 + ROW_SPACING;
        let details = text + message + ROW_SPACING;
        [title, text, details, details + 20.0 + ROW_SPACING]
    }
    /// The left edges of Details, and of Proceed and Back.
    fn columns(w: f32) -> (f32, [f32; 2]) {
        let left = ((w - WARNING) / 2.0).trunc();
        (
            left + (WARNING - DETAILS) / 2.0,
            [left, left + BUTTON + COLUMN_SPACING],
        )
    }
    /// A press: Details, Proceed (`gui.proceed`) or Back (`gui.back`).
    pub fn click(&self, atlas: &HudAtlas, (x, y): (f32, f32), size: (f32, f32)) -> Option<Click> {
        let (w, h) = size;
        if self.details {
            let (bx, by) = details_back(w, h);
            return ui::hovered((x, y), bx, by, BUTTON, 20.0).then_some(Click::Back);
        }
        let message = Self::message_lines(&atlas.font).len();
        let ([_, _, dy, footer], (dx, [px, bx])) = (Self::rows(message, h), Self::columns(w));
        if ui::hovered((x, y), dx, dy, DETAILS, 20.0) {
            return Some(Click::Details);
        }
        if ui::hovered((x, y), px, footer, BUTTON, 20.0) {
            return Some(Click::Proceed);
        }
        ui::hovered((x, y), bx, footer, BUTTON, 20.0).then_some(Click::Back)
    }
    pub fn draw(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cursor: (f32, f32),
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        let (w, h) = (batch.width, batch.height);
        crate::widgets::begin_screen(|| self.narration());
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, self.in_world);
        phases(crate::screen_draw::RenderPhase::Background, batch);
        let font = &atlas.font;
        if self.details {
            // `DetailsScreen`: the header's title, the packs, Back in the
            // footer.
            ui::list_background(batch, atlas, HEADER, h - HEADER, self.in_world);
            ui::separators(batch, atlas, HEADER, h - HEADER, self.in_world);
            let title = Text::translate("selectWorld.experimental.details.title", &[]);
            let tw = font.width_text(&title);
            batch.text_styled(
                atlas,
                &title,
                ((w - tw) / 2.0).trunc(),
                (HEADER - 9.0) / 2.0,
                u32::MAX,
                true,
            );
            // `getRowWidth` and `getRowLeft`; an entry's content is 2 inside its row, and the
            // first row 2 below the list's top.
            // shortcut: no scrolling, add it once feature packs can fill the screen.
            let row = (w * 3.0 / 4.0).trunc();
            let x = (w / 2.0).trunc() - (row / 2.0).trunc() + 2.0;
            for (i, entry) in self.entries.iter().enumerate() {
                let y = HEADER + 4.0 + i as f32 * ENTRY;
                batch.text_styled(atlas, &entry.title, x, y, u32::MAX, true);
                let line = Text::translate(
                    "selectWorld.experimental.details.entry",
                    &[Text::literal(entry.flags.clone())],
                );
                for (n, (l, _)) in font.split_lines(&line, row).into_iter().enumerate() {
                    batch.text_styled(atlas, &l, x, y + 12.0 + n as f32 * 9.0, u32::MAX, true);
                }
            }
            let (bx, by) = details_back(w, h);
            ui::action_button(
                batch,
                atlas,
                crate::widgets::Action::Back,
                bx,
                by,
                BUTTON,
                20.0,
                &Text::translate("gui.back", &[]),
                true,
                ui::hovered(cursor, bx, by, BUTTON, 20.0),
            );
            phases(crate::screen_draw::RenderPhase::Foreground, batch);
            return;
        }
        let message = Self::message_lines(font);
        let ([top, text, dy, footer], (dx, [px, bx])) =
            (Self::rows(message.len(), h), Self::columns(w));
        let title = Text::translate("selectWorld.experimental.title", &[]);
        for (line, y) in std::iter::once((&title, top)).chain(
            message
                .iter()
                .enumerate()
                .map(|(i, line)| (line, text + i as f32 * 9.0)),
        ) {
            let x = ((w - font.width_text(line)) / 2.0).trunc();
            batch.text_styled(atlas, line, x, y, u32::MAX, true);
        }
        ui::button(
            batch,
            atlas,
            dx,
            dy,
            DETAILS,
            20.0,
            &Text::translate("selectWorld.experimental.details", &[]),
            true,
            ui::hovered(cursor, dx, dy, DETAILS, 20.0),
        );
        crate::widgets::declare_action(
            crate::widgets::Action::Back,
            [bx, footer, BUTTON, 20.0],
            true,
        );
        for (fx, key) in [(px, "gui.proceed"), (bx, "gui.back")] {
            ui::button(
                batch,
                atlas,
                fx,
                footer,
                BUTTON,
                20.0,
                &Text::translate(key, &[]),
                true,
                ui::hovered(cursor, fx, footer, BUTTON, 20.0),
            );
        }
        phases(crate::screen_draw::RenderPhase::Foreground, batch);
    }
}

/// `DetailsScreen`'s Back, centred in the footer.
fn details_back(w: f32, h: f32) -> (f32, f32) {
    (
        ((w - BUTTON) / 2.0).trunc(),
        h - HEADER + ((HEADER - 20.0) / 2.0).trunc(),
    )
}
