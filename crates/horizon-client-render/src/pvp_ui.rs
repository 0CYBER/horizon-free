//! The PvP & HUD page, on the settings shell (`settings_shell`): a page for each of `pvp::rows`'
//! headers. Each option's value and what it does stay in `pvp::Opt`.
use crate::{
    extras::Item,
    extras_ui::item_row,
    lang,
    options_ui::Event,
    pvp,
    settings::Settings,
    settings_shell::{self as shell, Group, Output, Row, Screen, Sheet, Value},
};

const TITLE: &str = "horizon.pages.pvp";
const ABOUT: &str = "horizon.pages.pvp.tooltip";
/// The page that opens: what players come here for first.
const HUD: &str = "horizon.pvp.header.hud";
/// Its descriptions run long, as tooltips they were.
const NOTE_LINES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PvpRow {
    Preset,
    /// Opens the editor that moves the widgets.
    Editor,
    Item(Item),
}

#[derive(Default)]
pub(crate) struct PvpScreen {
    /// The host sets it: the editor moves what the game shows, so it opens only from a world.
    pub(crate) in_world: bool,
}

impl Screen for PvpScreen {
    /// A header of `pvp::rows` (a language key).
    type Page = &'static str;
    type Row = PvpRow;
    fn title(&self) -> &'static str {
        TITLE
    }
    fn note_lines(&self) -> usize {
        NOTE_LINES
    }
    fn stamp(&self, s: &Settings) -> u64 {
        shell::stamp_of(&(&s.extras.pvp, self.in_world))
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<&'static str, PvpRow>> {
        let mut sheets: Vec<Sheet<_, _>> = Vec::new();
        for row in pvp::rows() {
            match row {
                Err(name) => {
                    let rows = Vec::new();
                    let groups = vec![Group { name, rows }];
                    sheets.push(Sheet::new(name, lang::get(name), lang::get(ABOUT), groups));
                }
                Ok(opt) => {
                    if let Some(group) = sheets.last_mut().and_then(|s| s.groups.last_mut()) {
                        let item = Item::Pvp(opt);
                        group.rows.push(item_row(PvpRow::Item(item), item, s));
                    }
                }
            }
        }
        // A stable sort: the others keep their order.
        sheets.sort_by_key(|sheet| sheet.id != HUD);
        if let Some(first) = sheets.first_mut() {
            let press = |id, name, about| {
                Row::new(id, lang::get(name), Value::Press).about(lang::get(about))
            };
            let rows = vec![
                press(
                    PvpRow::Editor,
                    "horizon.pvp.editor",
                    "horizon.pvp.editor.tooltip",
                )
                .live(self.in_world),
                press(
                    PvpRow::Preset,
                    "horizon.pvp.preset",
                    "horizon.pvp.preset.tooltip",
                ),
            ];
            first.groups.insert(0, Group { name: TITLE, rows });
        }
        sheets
    }
    fn press(&mut self, s: &mut Settings, row: PvpRow, back: bool) -> Vec<Output> {
        let event = match row {
            PvpRow::Preset => {
                pvp::apply_preset(s);
                Event::Changed
            }
            PvpRow::Editor => Event::HudEditor,
            PvpRow::Item(item) => {
                item.cycle(&mut s.extras, back);
                Event::Changed
            }
        };
        vec![Output::Event(event)]
    }
    /// With the wheel extra on, the wheel over an option changes it, without a click.
    fn wheel_step(&mut self, s: &mut Settings, row: PvpRow, back: bool) -> Option<Vec<Output>> {
        matches!(row, PvpRow::Item(_)).then(|| self.press(s, row, back))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pvp::Opt,
        settings_shell::{Hosted, Shell},
    };

    const SIZE: (f32, f32) = (854.0, 480.0);

    fn click(shell: &mut Shell<PvpScreen>, s: &mut Settings, row: PvpRow) -> Vec<Output> {
        let at = shell.point_at(s, SIZE, row);
        shell.click(s, at, SIZE, false, false, false)
    }

    /// The page opens on the widgets, with the editor (from a world) and the preset over them.
    #[test]
    fn the_editor_and_the_preset_are_on_the_page_that_opens() {
        let mut s = Settings::default();
        let mut shell = Shell::<PvpScreen>::default();
        assert!(click(&mut shell, &mut s, PvpRow::Editor).is_empty());
        shell.screen.in_world = true;
        let opened = Output::Event(Event::HudEditor);
        assert!(click(&mut shell, &mut s, PvpRow::Editor).contains(&opened));
        click(&mut shell, &mut s, PvpRow::Preset);
        assert!(s.extras.pvp.hud.armour && s.extras.pvp.crosshair.custom);
        let fps = PvpRow::Item(Item::Pvp(Opt::HudFps));
        click(&mut shell, &mut s, fps);
        assert!(s.extras.pvp.hud.fps);
    }

    /// Every option of the page has its row, once.
    #[test]
    fn every_option_has_one_row() {
        let sheets = PvpScreen::default().sheets(&Settings::default());
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        let rows: Vec<PvpRow> = groups.flat_map(|g| g.rows).map(|r| r.id).collect();
        for &opt in Opt::ALL {
            let row = PvpRow::Item(Item::Pvp(opt));
            assert_eq!(rows.iter().filter(|&&r| r == row).count(), 1, "{opt:?}");
        }
    }
}
