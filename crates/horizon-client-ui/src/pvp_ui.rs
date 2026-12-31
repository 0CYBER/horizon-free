//! The PvP & HUD page, on the settings shell (`settings_shell`): `pvp::pages`' pages and groups.
//! A switch's own settings show under it while it is on, a number is a slider, and a colour opens
//! its picker under its row. Each option's value and what it does stay in `pvp::Opt`.
use crate::{
    extras::Item,
    extras_ui::item_row,
    graphics_style::Swatch,
    hud::rgba,
    lang,
    options_ui::Event,
    pvp::{self, Colour, Opt},
    settings::Settings,
    settings_shell::{self as shell, Group, Output, Row, Screen, Sheet, Value},
};

const TITLE: &str = "horizon.pages.pvp";
const ABOUT: &str = "horizon.pages.pvp.tooltip";
/// Its descriptions run long, as tooltips they were.
const NOTE_LINES: usize = 5;

/// One of the picker's sliders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    Hue,
    Saturation,
    Brightness,
}
impl Channel {
    const ALL: [Channel; 3] = [Channel::Hue, Channel::Saturation, Channel::Brightness];
    fn name(self) -> &'static str {
        match self {
            Channel::Hue => "horizon.pvp.picker.hue",
            Channel::Saturation => "horizon.pvp.picker.saturation",
            Channel::Brightness => "horizon.pvp.picker.brightness",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PvpRow {
    Preset,
    /// Every option back to vanilla's.
    Reset,
    /// Opens the editor that moves the widgets.
    Editor,
    Item(Item),
    /// The open picker's rows: its palette (`Opt::palette`'s index), its field and its sliders.
    Palette(Opt, usize),
    Field(Opt),
    Channel(Opt, Channel),
}

/// A colour as the picker moves it: hue, saturation and brightness, 0 to 1 each.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hsv([f32; 3]);
impl Hsv {
    fn of([r, g, b]: [u8; 3]) -> Self {
        let [r, g, b] = [r, g, b].map(|c| f32::from(c) / 255.0);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let range = max - min;
        let sixths = if range == 0.0 {
            0.0
        } else if max == r {
            ((g - b) / range).rem_euclid(6.0)
        } else if max == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        let saturation = if max == 0.0 { 0.0 } else { range / max };
        Self([sixths / 6.0, saturation, max])
    }
    fn rgb(self) -> [u8; 3] {
        let Self([h, s, v]) = self;
        [5.0, 3.0, 1.0].map(|n| {
            let k = (n + h * 6.0) % 6.0;
            let c = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
            (c * 255.0).round() as u8
        })
    }
    /// As the HUD draws it.
    fn hud(self) -> u32 {
        let [r, g, b] = self.rgb();
        rgba(r, g, b, 255)
    }
    fn channel(self, channel: Channel) -> f32 {
        self.0[channel as usize]
    }
    fn with(mut self, channel: Channel, v: f32) -> Self {
        self.0[channel as usize] = v;
        self
    }
    /// The colours `channel`'s slider goes through.
    fn ramp(self, channel: Channel) -> Vec<u32> {
        let (from, ends) = match channel {
            // Every hue at its fullest, whatever the colour is now.
            Channel::Hue => (Self([0.0, 1.0, 1.0]), 6),
            _ => (self, 1),
        };
        let stop = |i: u8| from.with(channel, f32::from(i) / f32::from(ends)).hud();
        (0..=ends).map(stop).collect()
    }
}

#[derive(Default)]
pub(crate) struct PvpScreen {
    /// The host sets it: the editor moves what the game shows, so it opens only from a world.
    pub(crate) in_world: bool,
    /// The colour whose picker is open.
    open: Option<Opt>,
    /// Where the picker was last moved: a grey or a black has no hue of its own to go back to.
    moved: Option<Hsv>,
}

/// A colour's sample.
fn sample(colour: Option<Colour>) -> Swatch {
    match colour {
        None => Swatch::Off,
        Some(Colour::Inverted) => Swatch::Inverted,
        Some(colour) => {
            let [r, g, b] = colour.rgb();
            Swatch::Solid(rgba(r, g, b, 255))
        }
    }
}
fn colour_name(colour: Option<Colour>) -> String {
    colour.map_or_else(|| lang::get_or("Off", "Off"), Colour::label)
}

impl PvpScreen {
    /// What the picker of `opt` shows: where it was moved, while that is still the colour.
    fn hsv(&self, opt: Opt, s: &Settings) -> Hsv {
        let rgb = opt.colour(&s.extras.pvp).unwrap_or(Colour::White).rgb();
        let moved = self.moved.filter(|moved| moved.rgb() == rgb);
        moved.unwrap_or_else(|| Hsv::of(rgb))
    }
    fn pick_hsv(&mut self, s: &mut Settings, opt: Opt, to: Hsv) {
        self.moved = Some(to);
        opt.set_colour(&mut s.extras.pvp, Some(Colour::from_rgb(to.rgb())));
    }
    /// An option's row, and its picker's under it while that is open.
    fn option_rows(&self, opt: Opt, s: &Settings, rows: &mut Vec<Row<PvpRow>>) {
        let p = &s.extras.pvp;
        let item = Item::Pvp(opt);
        let mut row = item_row(PvpRow::Item(item), item, s);
        row.sub = opt.parent().is_some();
        row.folded = !row.live;
        let text = || opt.value(p).unwrap_or_default();
        if let Some(range) = opt.range() {
            let value = opt.number(&mut p.clone()).map_or(0, |v| *v);
            row.value = Value::Slider {
                position: range.position(value),
                steps: Some(range.stops()),
                text: text(),
            };
        }
        let live = row.live;
        let open = self.open == Some(opt) && live;
        if opt.colour_kind().is_some() {
            row.value = Value::Colour {
                text: text(),
                sample: sample(opt.colour(p)),
                open,
            };
        }
        rows.push(row);
        if open {
            self.picker_rows(opt, s, rows);
        }
    }
    fn picker_rows(&self, opt: Opt, s: &Settings, rows: &mut Vec<Row<PvpRow>>) {
        let chosen = opt.colour(&s.extras.pvp);
        let part = |id, name, value| Row {
            sub: true,
            attached: true,
            ..Row::new(id, name, value)
        };
        let palette = opt.palette();
        let count = palette.len();
        for (i, colour) in palette.into_iter().enumerate() {
            let value = Value::Swatch {
                sample: sample(colour),
                picked: colour == chosen,
            };
            let id = PvpRow::Palette(opt, i);
            rows.push(part(id, colour_name(colour), value).slot(i, count));
        }
        let hsv = self.hsv(opt, s);
        let hue = Hsv([hsv.channel(Channel::Hue), 1.0, 1.0]).hud();
        let at = (
            hsv.channel(Channel::Saturation),
            hsv.channel(Channel::Brightness),
        );
        let field = Value::Field { hue, at };
        let name = lang::get("horizon.pvp.picker");
        let about = lang::get("horizon.pvp.picker.field.tooltip");
        rows.push(part(PvpRow::Field(opt), name, field).about(about));
        for channel in Channel::ALL {
            let position = hsv.channel(channel);
            let (steps, text) = match channel {
                Channel::Hue => (360, format!("{}\u{b0}", (position * 360.0).round())),
                _ => (100, format!("{}%", (position * 100.0).round())),
            };
            let value = Value::Slider {
                position,
                steps: Some(steps),
                text,
            };
            let id = PvpRow::Channel(opt, channel);
            rows.push(Row {
                ramp: Some(hsv.ramp(channel)),
                ..part(id, lang::get(channel.name()), value)
                    .about(lang::get("horizon.pvp.picker.tooltip"))
            });
        }
    }
}

impl Screen for PvpScreen {
    /// One of `pvp::pages`, by its name (a language key).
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
        let mut sheets = Vec::new();
        for page in pvp::pages() {
            let mut groups = Vec::new();
            for (name, opts) in page.groups {
                let mut rows = Vec::new();
                for opt in opts {
                    self.option_rows(opt, s, &mut rows);
                }
                groups.push(Group { name, rows });
            }
            let (name, about) = (lang::get(page.name), lang::get(ABOUT));
            sheets.push(Sheet::new(page.name, name, about, groups));
        }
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
                    "horizon.pvp.preset.about",
                ),
                press(
                    PvpRow::Reset,
                    "horizon.pvp.reset",
                    "horizon.pvp.reset.tooltip",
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
            PvpRow::Reset => {
                s.extras.pvp = pvp::Pvp::default();
                self.moved = None;
                Event::Changed
            }
            PvpRow::Editor => Event::HudEditor,
            PvpRow::Item(Item::Pvp(opt)) if opt.colour_kind().is_some() => {
                self.open = (self.open != Some(opt)).then_some(opt);
                self.moved = None;
                return Vec::new();
            }
            PvpRow::Item(item) => {
                item.cycle(&mut s.extras, back);
                Event::Changed
            }
            PvpRow::Palette(opt, i) => {
                self.moved = None;
                if let Some(&colour) = opt.palette().get(i) {
                    opt.set_colour(&mut s.extras.pvp, colour);
                }
                Event::Changed
            }
            PvpRow::Field(_) | PvpRow::Channel(..) => return Vec::new(),
        };
        vec![Output::Event(event)]
    }
    fn slide(&mut self, s: &mut Settings, row: PvpRow, position: f32) {
        match row {
            PvpRow::Item(Item::Pvp(opt)) => {
                if let (Some(range), Some(v)) = (opt.range(), opt.number(&mut s.extras.pvp)) {
                    *v = range.at(position);
                }
            }
            PvpRow::Channel(opt, channel) => {
                let to = self.hsv(opt, s).with(channel, position);
                self.pick_hsv(s, opt, to);
            }
            _ => {}
        }
    }
    fn slide_field(&mut self, s: &mut Settings, row: PvpRow, (across, up): (f32, f32)) {
        if let PvpRow::Field(opt) = row {
            let to = self.hsv(opt, s);
            let to = to.with(Channel::Saturation, across);
            self.pick_hsv(s, opt, to.with(Channel::Brightness, up));
        }
    }
    fn entered(&mut self, s: &mut Settings, row: PvpRow, text: &str) -> Vec<Output> {
        let (PvpRow::Item(Item::Pvp(opt)), Some(colour)) = (row, Colour::from_code(text)) else {
            return Vec::new();
        };
        self.moved = None;
        opt.set_colour(&mut s.extras.pvp, Some(colour));
        vec![Output::Event(Event::Changed)]
    }
    /// Undo, for a Reset or a preset pressed by mistake.
    fn undoes(&self) -> bool {
        true
    }
    fn undo(&mut self, s: &mut Settings, before: &Settings) -> Vec<Output> {
        self.moved = None;
        s.extras.pvp = before.extras.pvp.clone();
        // What else the preset turns on.
        s.toggle_sprint = before.toggle_sprint;
        s.mods.enabled = before.mods.enabled.clone();
        s.mods.disabled = before.mods.disabled.clone();
        Vec::new()
    }
    fn differs(&self, s: &Settings, before: &Settings) -> Option<bool> {
        let read = |s: &Settings| {
            let mods = (s.mods.enabled.clone(), s.mods.disabled.clone());
            (s.toggle_sprint, mods)
        };
        Some(s.extras.pvp != before.extras.pvp || read(s) != read(before))
    }
    /// With the wheel extra on, the wheel over a switch or a choice changes it, without a click;
    /// a slider and a colour leave it to scroll the list.
    fn wheel_step(&mut self, s: &mut Settings, row: PvpRow, back: bool) -> Option<Vec<Output>> {
        let steps = matches!(row, PvpRow::Item(Item::Pvp(opt))
            if opt.range().is_none() && opt.colour_kind().is_none());
        steps.then(|| self.press(s, row, back))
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
        assert!(s.extras.pvp.hud.armour && s.extras.pvp.hud.effects);
        // Sneaking stays held: only sprint has to do with a fight.
        assert!(s.toggle_sprint && !s.toggle_crouch);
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

    fn item(opt: Opt) -> PvpRow {
        PvpRow::Item(Item::Pvp(opt))
    }

    /// A widget's own settings show once it is on, and a search finds them before that.
    #[test]
    fn a_switchs_settings_show_while_it_is_on_or_searched_for() {
        let mut s = Settings::default();
        let mut shell = Shell::<PvpScreen>::default();
        let gap = item(Opt::HudArmourGap);
        let shows = |shell: &mut Shell<PvpScreen>, s: &Settings| {
            shell.listed(s, SIZE).iter().any(|(_, row)| *row == gap)
        };
        assert!(!shows(&mut shell, &s));
        shell.set_search("gap between");
        assert!(shows(&mut shell, &s));
        shell.set_search("");
        click(&mut shell, &mut s, item(Opt::HudArmour));
        assert!(shows(&mut shell, &s));
    }

    /// A press on a colour opens its picker: the palette, the field and the sliders set it, and a
    /// hue stays where it was put while the colour is too dark to have one.
    #[test]
    fn a_colour_is_picked_from_its_palette_field_and_sliders() {
        let mut s = Settings::default();
        let mut shell = Shell::<PvpScreen>::default();
        shell.show("horizon.pvp.header.crosshair");
        let opt = Opt::CrosshairColour;
        let hue = PvpRow::Channel(opt, Channel::Hue);
        let listed = |shell: &mut Shell<PvpScreen>, s: &Settings| {
            shell.listed(s, SIZE).iter().any(|(_, row)| *row == hue)
        };
        assert!(!listed(&mut shell, &s));
        click(&mut shell, &mut s, item(opt));
        assert!(listed(&mut shell, &s));
        let red = opt.palette().iter().position(|&c| c == Some(Colour::Red));
        let screen = &mut shell.screen;
        screen.press(&mut s, PvpRow::Palette(opt, red.unwrap()), false);
        assert_eq!(s.extras.pvp.crosshair.colour, Colour::Red);
        screen.slide(&mut s, hue, 0.5);
        assert_eq!(s.extras.pvp.crosshair.colour.rgb(), [0, 255, 255]);
        screen.slide_field(&mut s, PvpRow::Field(opt), (1.0, 0.0));
        assert_eq!(s.extras.pvp.crosshair.colour, Colour::Black);
        screen.slide_field(&mut s, PvpRow::Field(opt), (0.5, 1.0));
        assert_eq!(s.extras.pvp.crosshair.colour.rgb(), [128, 255, 255]);
        click(&mut shell, &mut s, item(opt));
        assert!(!listed(&mut shell, &s));
    }

    /// Reset puts every option back, and Undo brings the player's back.
    #[test]
    fn reset_goes_back_to_vanilla_and_undo_returns() {
        let mut s = Settings::default();
        s.extras.pvp.hud.armour_gap = 9;
        s.extras.pvp.crosshair.colour = Colour::Red;
        let own = s.extras.pvp.clone();
        let mut shell = Shell::<PvpScreen>::default();
        click(&mut shell, &mut s, PvpRow::Reset);
        assert_eq!(s.extras.pvp, pvp::Pvp::default());
        let before = Settings {
            extras: crate::extras::Extras {
                pvp: own.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(shell.screen.differs(&s, &before), Some(true));
        shell.screen.undo(&mut s, &before);
        assert_eq!(s.extras.pvp, own);
    }

    /// A press on the code selects it, so typing replaces it; it counts once it is whole, and
    /// Escape ends the typing without leaving the page.
    #[test]
    fn a_colours_code_can_be_typed() {
        use winit::keyboard::KeyCode as K;
        let mut s = Settings::default();
        let mut shell = Shell::<PvpScreen>::default();
        let opt = Opt::HudTextColour;
        let code = shell.code_at(&s, SIZE, item(opt));
        shell.click(&mut s, code, SIZE, false, false, false);
        assert!(shell.typing() && shell.screen.open.is_none());
        for digit in ["#", "1", "2", "a", "b", "e"] {
            shell.key(&mut s, K::KeyA, Some(digit), false, SIZE);
        }
        assert_eq!(s.extras.pvp.hud.text, Colour::White);
        shell.key(&mut s, K::KeyA, Some("F"), false, SIZE);
        assert_eq!(s.extras.pvp.hud.text, Colour::Rgb([0x12, 0xAB, 0xEF]));
        // Text that comes without a key: an input method, a controller's keyboard, a paste.
        shell.click(&mut s, code, SIZE, false, false, false);
        shell.type_text("ff0000");
        assert!(!shell.take_typed(&mut s).is_empty());
        assert_eq!(s.extras.pvp.hud.text, Colour::Red);
        assert!(shell.key(&mut s, K::Escape, None, false, SIZE).is_empty());
        assert!(!shell.typing());
        // The row has the focus: typing starts a code without a click.
        for digit in ["0", "0", "f", "f", "0", "0"] {
            shell.key(&mut s, K::KeyA, Some(digit), false, SIZE);
        }
        assert_eq!(s.extras.pvp.hud.text, Colour::Rgb([0, 255, 0]));
        shell.key(&mut s, K::Enter, None, false, SIZE);
        let left = shell.key(&mut s, K::Escape, None, false, SIZE);
        assert_eq!(left, vec![Output::Done]);
    }

    /// Dragging on the field follows the pointer, and stops at its edges.
    #[test]
    fn dragging_on_the_field_sets_saturation_and_brightness() {
        let mut s = Settings::default();
        let mut shell = Shell::<PvpScreen>::default();
        let opt = Opt::HudTextColour;
        click(&mut shell, &mut s, item(opt));
        shell
            .screen
            .slide(&mut s, PvpRow::Channel(opt, Channel::Hue), 0.0);
        let (x, y) = shell.point_at(&s, SIZE, PvpRow::Field(opt));
        shell.click(&mut s, (x + 60.0, y), SIZE, false, false, false);
        assert_ne!(s.extras.pvp.hud.text, Colour::White);
        // Far past its top right corner: the hue at its fullest.
        shell.click(&mut s, (SIZE.0, 0.0), SIZE, true, false, false);
        assert_eq!(s.extras.pvp.hud.text, Colour::Red);
        assert!(shell.release().is_some());
    }

    #[test]
    fn hue_saturation_and_brightness_convert_both_ways() {
        let known = [
            ([255, 255, 255], [0.0, 0.0, 1.0]),
            ([0, 0, 0], [0.0, 0.0, 0.0]),
            ([255, 0, 0], [0.0, 1.0, 1.0]),
            ([0, 128, 0], [1.0 / 3.0, 1.0, 128.0 / 255.0]),
            ([128, 128, 255], [2.0 / 3.0, 127.0 / 255.0, 1.0]),
        ];
        for (rgb, hsv) in known {
            let Hsv(found) = Hsv::of(rgb);
            let near = found.iter().zip(hsv).all(|(a, b)| (a - b).abs() < 1e-5);
            assert!(near, "{rgb:?}: {found:?}");
            assert_eq!(Hsv(hsv).rgb(), rgb);
        }
    }

    #[test]
    fn a_slider_sets_the_value_of_its_stop() {
        let mut s = Settings::default();
        let mut screen = PvpScreen::default();
        for (position, gap) in [(0.0, 0), (0.5, 8), (1.0, 16)] {
            screen.slide(&mut s, item(Opt::HudArmourGap), position);
            assert_eq!(s.extras.pvp.hud.armour_gap, gap);
        }
        // No position goes past vanilla's 2.5 pixels.
        screen.slide(&mut s, item(Opt::HitboxThickness), 1.0);
        assert_eq!(s.extras.pvp.look().hitboxes.width, 2.5);
    }
}
