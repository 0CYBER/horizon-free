//! CreateWorldScreen's Experiments screen (`ExperimentsScreen`): the feature
//! packs the jar ships, each with an on/off switch, under the red warning that
//! they cannot be turned off after the world is created.
//!
//! The layout follows vanilla's: `HeaderAndFooterLayout` (a 33-pixel title
//! header and footer, the contents starting 30 pixels under the header), a
//! `MultiLineTextWidget` warning 310 wide, then a `SwitchGrid` 299 wide with
//! its information underneath each switch.
use crate::{
    font::Font,
    hud::{HudAtlas, HudBatch},
    text::{Text, named_color},
    ui,
};

/// `HeaderAndFooterLayout`'s header and footer.
const HEADER: f32 = 33.0;
const FOOTER: f32 = 33.0;
/// `SwitchGrid.builder(299)`, its `DEFAULT_SWITCH_BUTTON_WIDTH` and the
/// information's maximum width (`width - paddingLeft - buttonWidth`).
const GRID: f32 = 299.0;
const BUTTON: f32 = 44.0;
const INFO: f32 = 266.0 - 11.0;
/// `ExperimentsScreen.MAIN_CONTENT_WIDTH`: the warning's maximum width.
const WARNING: f32 = 310.0;
/// `withInfoUnderneath(2, true)`: two rows of information, always that tall.
const MAX_INFO_ROWS: usize = 2;
/// `withRowSpacing(4)`.
const ROW_SPACING: f32 = 4.0;
/// One switch and its two information rows, `rowSpacing` included.
const FLAG_HEIGHT: f32 = 20.0 + ROW_SPACING + (9.0 * MAX_INFO_ROWS as f32);
/// `ExperimentsScreen.SCROLL_AREA_MIN_HEIGHT`: the `ScrollableLayout`'s
/// initial maximum height, which `repositionElements` then grows into the
/// space left above the footer. Its wheel rate is `defaultSettings(10)`.
const SCROLL_MAX_HEIGHT: f32 = 130.0;
const SCROLL_RATE: f32 = 10.0;
/// `ScrollableLayout`'s reserve on each side (scrollbar spacing 4 + width 6)
/// and its `setMinWidth(310)`.
const SCROLL_RESERVE: f32 = 4.0 + 6.0;

/// One feature pack: `SwitchGrid.addSwitch(...).withInfo(description)`.
pub struct Flag {
    pub id: String,
    pub title: Text,
    pub description: Text,
    pub enabled: bool,
}

/// What a press asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// `gui.done`: the switches go to the selection.
    Done,
    /// `gui.cancel` or Escape.
    Cancel,
}

/// A press on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    /// The i-th switch.
    Switch(usize),
    Outcome(Outcome),
}

/// The screen.
pub struct ExperimentsScreen {
    pub flags: Vec<Flag>,
    pub in_world: bool,
    /// The `ScrollableLayout`'s scroll (`AbstractScrollArea`), kept in a
    /// `Cell` as the title keeps its world list's.
    scroll: std::cell::Cell<ui::Scroll>,
    /// The warning's line count from the last draw, for the wheel and the
    /// scrollbar drag, which are routed without the atlas.
    warning_rows: std::cell::Cell<usize>,
}
impl ExperimentsScreen {
    pub fn new(flags: Vec<Flag>) -> Self {
        Self {
            flags,
            in_world: false,
            scroll: std::cell::Cell::default(),
            warning_rows: std::cell::Cell::default(),
        }
    }
    /// The `SwitchGrid` layout's height: every switch's rows and the spacing
    /// between them (none after the last).
    fn content_height(&self) -> f32 {
        match self.flags.len() {
            0 => 0.0,
            n => n as f32 * FLAG_HEIGHT - ROW_SPACING,
        }
    }
    /// `HeaderAndFooterLayout.arrangeElements` and
    /// `ExperimentsScreen.repositionElements` for a warning `warn_h` high on
    /// a screen `h` high: the contents' y, the grid's top and the scroll
    /// area's bottom. The contents start at header+30, but no lower than
    /// leaves their height above the footer, so on a short screen the whole
    /// column (warning included) shifts up and the scroll area keeps the
    /// 130 it was first given instead of growing.
    fn layout(&self, warn_h: f32, h: f32) -> (f32, f32, f32) {
        let content = self.content_height();
        let first = content.min(SCROLL_MAX_HEIGHT);
        let contents_h = warn_h + 15.0 + first;
        let y = Self::content_top().min(h - FOOTER - contents_h);
        let grid_top = y + warn_h + 15.0;
        let extra = h - FOOTER - (grid_top + first);
        let bottom = grid_top + content.min((first + extra).max(0.0));
        (y, grid_top, bottom)
    }
    /// The scroll area's top and bottom for a warning `warn_h` high.
    fn viewport(&self, warn_h: f32, h: f32) -> (f32, f32) {
        let (_, top, bottom) = self.layout(warn_h, h);
        (top, bottom)
    }
    /// The viewport the wheel and the drag see, from the last draw's warning.
    fn cached_viewport(&self, size: (f32, f32)) -> (f32, f32) {
        self.viewport(9.0 * self.warning_rows.get() as f32, size.1)
    }
    /// The scrollbar's x: the 310-wide (`setMinWidth`) container centred,
    /// its bar in the right reserve.
    fn scrollbar_x(w: f32) -> f32 {
        (w / 2.0).floor() + WARNING / 2.0 + SCROLL_RESERVE - 6.0
    }
    /// `AbstractScrollArea.mouseScrolled`, at its rate of 10.
    pub fn wheel(&self, delta: f32, size: (f32, f32)) {
        let (top, bottom) = self.cached_viewport(size);
        let mut scroll = self.scroll.get();
        scroll.wheel(delta, SCROLL_RATE, top, bottom, self.content_height());
        self.scroll.set(scroll);
    }
    /// `AbstractScrollArea.updateScrolling`: a press on the scrollbar
    /// column holds it.
    pub fn press_scroll(&self, atlas: &HudAtlas, cursor: (f32, f32), size: (f32, f32)) -> bool {
        let (top, bottom) = self.viewport(self.warn_h(&atlas.font), size.1);
        let mut scroll = self.scroll.get();
        let held = scroll.press(
            cursor,
            Self::scrollbar_x(size.0),
            top,
            bottom,
            self.content_height(),
        );
        self.scroll.set(scroll);
        held
    }
    /// `mouseDragged` while the scrollbar is held.
    pub fn drag_scroll(&self, cursor: (f32, f32), size: (f32, f32)) -> bool {
        if !self.scroll.get().held() {
            return false;
        }
        let (top, bottom) = self.cached_viewport(size);
        let mut scroll = self.scroll.get();
        scroll.drag(cursor.1, top, bottom, self.content_height());
        self.scroll.set(scroll);
        true
    }
    /// `onRelease`.
    pub fn release_scroll(&mut self) {
        self.scroll.get_mut().release();
    }
    /// `HeaderAndFooterLayout.arrangeElements`: the contents' preferred y,
    /// the header's height plus 30 (before its short-screen clamp).
    fn content_top() -> f32 {
        HEADER + 30.0
    }
    /// The warning, red (`ExperimentsScreen.INFO`).
    fn warning(&self) -> Text {
        Text::translate("selectWorld.experiments.info", &[])
            .with_color(named_color("red").unwrap_or(0xFF5555))
    }
    /// The warning's lines (`MultiLineTextWidget.setMaxWidth(310)`).
    fn warning_lines(&self, font: &Font) -> Vec<Text> {
        font.split_lines(&self.warning(), WARNING)
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    }
    /// `getNarrationMessage`: the title, then the warning.
    fn narration(&self) -> crate::widgets::ScreenInfo {
        crate::widgets::ScreenInfo::new(
            "create_world/experiments",
            crate::widgets::join_for_narration(&[
                &Text::translate("selectWorld.experiments", &[]).plain(),
                &self.warning().plain(),
            ]),
        )
    }
    /// The warning's height (9 a line), for [`Self::layout`].
    fn warn_h(&self, font: &Font) -> f32 {
        9.0 * self.warning_lines(font).len() as f32
    }
    fn grid_left(w: f32) -> f32 {
        ((w - GRID) / 2.0).trunc()
    }
    /// The i-th switch's button (`alignHorizontallyRight` in the 44-wide
    /// column), shifted by the scroll amount as the container shifts its
    /// content (`content.setY(top - (int) scrollAmount)`).
    fn switch_rect(&self, grid_top: f32, w: f32, i: usize) -> (f32, f32) {
        let top = grid_top + i as f32 * FLAG_HEIGHT - self.scroll.get().amount;
        (Self::grid_left(w) + GRID - BUTTON, top)
    }
    /// A press: a switch, Done (`gui.done`) or Cancel (`gui.cancel`). A
    /// switch scrolled out of the `ScrollableLayout` is not pressed.
    pub fn click(&self, atlas: &HudAtlas, (x, y): (f32, f32), size: (f32, f32)) -> Option<Click> {
        let (_, grid_top, bottom) = self.layout(self.warn_h(&atlas.font), size.1);
        let top = grid_top;
        for i in 0..self.flags.len() {
            let (bx, by) = self.switch_rect(grid_top, size.0, i);
            if (top..bottom).contains(&y) && ui::hovered((x, y), bx, by, BUTTON, 20.0) {
                return Some(Click::Switch(i));
            }
        }
        let [(dx, dy), (cx, cy)] = footer(size.0, size.1);
        if ui::hovered((x, y), dx, dy, 150.0, 20.0) {
            return Some(Click::Outcome(Outcome::Done));
        }
        if ui::hovered((x, y), cx, cy, 150.0, 20.0) {
            return Some(Click::Outcome(Outcome::Cancel));
        }
        None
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
        // `addTitleHeader`: the title centred in the header's 33 pixels.
        let title = Text::translate("selectWorld.experiments", &[]);
        let tw = font.width_text(&title);
        batch.text_styled(
            atlas,
            &title,
            ((w - tw) / 2.0).trunc(),
            (HEADER - 9.0) / 2.0,
            u32::MAX,
            true,
        );
        // The warning, centred as a 310-wide block, at the contents' y
        // `arrangeElements` settled on (shifted up when they do not fit).
        let warning = self.warning_lines(font);
        self.warning_rows.set(warning.len());
        let (contents_y, grid_top, bottom) = self.layout(9.0 * warning.len() as f32, h);
        let mut y = contents_y;
        for line in &warning {
            batch.text_styled(
                atlas,
                line,
                ((w - WARNING) / 2.0).trunc(),
                y,
                u32::MAX,
                true,
            );
            y += 9.0;
        }
        // The `ScrollableLayout`: its content shifted by the scroll amount
        // and scissored to the container, its scrollbar at the right.
        let top = grid_top;
        let mut scroll = self.scroll.get();
        scroll.clamp(top, bottom, self.content_height());
        self.scroll.set(scroll);
        let left = Self::grid_left(w);
        let gray = named_color("gray").unwrap_or(0xAAAAAA);
        let first = batch.vertices.len();
        let mark = crate::widgets::frame_mark();
        for (i, flag) in self.flags.iter().enumerate() {
            let (bx, by) = self.switch_rect(grid_top, w, i);
            let label_y = by + 5.0;
            batch.text_styled(atlas, &flag.title, left, label_y, u32::MAX, true);
            let hover =
                (top..bottom).contains(&cursor.1) && ui::hovered(cursor, bx, by, BUTTON, 20.0);
            let value = Text::translate(
                if flag.enabled {
                    "options.on"
                } else {
                    "options.off"
                },
                &[],
            );
            ui::button_as(
                batch,
                atlas,
                bx,
                by,
                BUTTON,
                20.0,
                &value,
                true,
                hover,
                |rect| switch_narration(flag, rect),
            );
            let mut info_y = by + 20.0;
            // `withInfoUnderneath(2, true)`: two rows, always that tall.
            for line in font
                .split_lines(&flag.description.clone().with_color(gray), INFO)
                .into_iter()
                .take(MAX_INFO_ROWS)
            {
                batch.text_styled(atlas, &line.0, left, info_y, u32::MAX, true);
                info_y += 9.0;
            }
        }
        batch.clip_since(first, 0.0, top, w, bottom);
        crate::widgets::clip_frame(mark, top, bottom);
        ui::scrollbar(
            batch,
            atlas,
            Self::scrollbar_x(w),
            top,
            bottom,
            self.content_height(),
            scroll.amount,
        );
        let [(dx, dy), (cx, cy)] = footer(w, h);
        for (action, fx, fy, key) in [
            (crate::widgets::Action::Done, dx, dy, "gui.done"),
            (crate::widgets::Action::Cancel, cx, cy, "gui.cancel"),
        ] {
            let hover = ui::hovered(cursor, fx, fy, 150.0, 20.0);
            ui::action_button(
                batch,
                atlas,
                action,
                fx,
                fy,
                150.0,
                20.0,
                &Text::translate(key, &[]),
                true,
                hover,
            );
        }
        phases(crate::screen_draw::RenderPhase::Foreground, batch);
    }
}

/// `HeaderAndFooterLayout`: two 150-wide buttons 8 apart in the 33-pixel
/// footer.
fn footer(w: f32, h: f32) -> [(f32, f32); 2] {
    let x = ((w - 308.0) / 2.0).trunc();
    let y = h - FOOTER + 6.0;
    [(x, y), (x + 158.0, y)]
}

/// `ExperimentsScreen.init`: every feature pack the jar ships under
/// `data/minecraft/datapacks`, switched on when `enabled` holds its id.
pub fn repository_flags(
    resources: &std::path::Path,
    enabled: &[String],
    additional: &[std::sync::Arc<crate::datapack::DataPack>],
) -> Vec<Flag> {
    crate::datapack::feature_repository(resources, additional)
        .into_iter()
        // A mod's hidden pack stays out (`PackRegistration::hidden`); Done only touches the
        // listed packs, so a hidden one keeps its selection.
        .filter(|pack| !pack.selection.as_ref().is_some_and(|info| info.hidden))
        .map(|pack| {
            let id = pack.id.clone();
            // `ExperimentsScreen.getHumanReadableTitle`.
            let name = format!("dataPack.{id}.name");
            let title = if let Some(info) = &pack.selection {
                info.title.clone()
            } else if crate::lang::has(&name) {
                Text::translate(&name, &[])
            } else {
                Text::literal(id.clone())
            };
            Flag {
                enabled: enabled.contains(&id),
                description: pack.selection.as_ref().map_or_else(
                    || Text::translate(&format!("dataPack.{id}.description"), &[]),
                    |info| info.description.clone(),
                ),
                id,
                title,
            }
        })
        .collect()
}

/// `SwitchGrid`: a value-only CycleButton, narrated as
/// joinForNarration(label, its default narration, info).
fn switch_narration(flag: &Flag, rect: [f32; 4]) -> crate::widgets::Narratable {
    let value = |on: bool| Text::translate(if on { "options.on" } else { "options.off" }, &[]);
    let own = Text::translate(
        "options.generic_value",
        &[Text::literal(""), value(flag.enabled)],
    );
    let own = Text::translate("gui.narrate.button", &[own]).plain();
    crate::widgets::Narratable::new(
        crate::widgets::What::NamedCycle {
            title: crate::widgets::join_for_narration(&[
                &flag.title.plain(),
                &own,
                &flag.description.plain(),
            ]),
            next: value(!flag.enabled).plain(),
            active: true,
        },
        rect,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn feature(id: &str, hidden: bool) -> std::sync::Arc<crate::datapack::DataPack> {
        let mut pack = crate::datapack::DataPack::from_source(
            id.into(),
            horizon_assets::resource_source::ResourceSource::directory(
                "/nonexistent/horizon-test-assets".into(),
            ),
        );
        pack.selection = Some(crate::pack_screen::PackInfo {
            id: id.into(),
            title: Text::literal(id),
            description: Text::literal("Feature fixture"),
            description_style: Default::default(),
            source: crate::pack_screen::Source::Feature,
            compat: crate::pack_screen::Compat::Compatible,
            icon: None,
            required: false,
            position: crate::packs::Position::Bottom,
            fixed: false,
            hidden,
        });
        std::sync::Arc::new(pack)
    }

    fn flag(id: &str) -> Flag {
        Flag {
            id: id.into(),
            title: Text::literal(id),
            description: Text::literal("Feature fixture"),
            enabled: false,
        }
    }

    #[test]
    fn a_switch_is_narrated_with_its_title_and_description() {
        let language = crate::lang::Language::of(
            "en_us",
            [
                ("options.on", "ON"),
                ("options.off", "OFF"),
                ("options.generic_value", "%s: %s"),
                ("gui.narrate.button", "%s button"),
            ]
            .map(|(k, v)| (k.into(), v.into())),
        );
        let (said, _) =
            crate::lang::scoped(language, || switch_narration(&flag("Trades"), [0.0; 4]));
        let crate::widgets::What::NamedCycle { title, next, .. } = said.what else {
            panic!("{:?}", said.what);
        };
        assert_eq!(title, "Trades. : OFF button. Feature fixture");
        assert_eq!(next, "ON");
    }

    #[test]
    fn the_grid_height_is_every_switch_but_the_last_spacing() {
        // 42 a switch (20 button, 4 spacing, 2x9 information), no trailing
        // spacing after the last.
        let screen =
            |n: usize| ExperimentsScreen::new((0..n).map(|i| flag(&i.to_string())).collect());
        assert_eq!(screen(0).content_height(), 0.0);
        assert_eq!(screen(1).content_height(), 42.0 - ROW_SPACING);
        assert_eq!(
            screen(10).content_height(),
            10.0 * FLAG_HEIGHT - ROW_SPACING
        );
    }

    #[test]
    fn arrange_elements_clamps_the_contents_up_on_a_short_screen() {
        // `HeaderAndFooterLayout.arrangeElements` puts the contents at
        // min(63, h-33-contentsHeight), contentsHeight being the warning,
        // its 15 padding and the scroll area at its first height
        // (min(content, 130)); `repositionElements` then grows that area
        // by what is left above the footer. A 27-high warning over a
        // 416-high grid (10 switches) prefers a grid top of 105.
        let screen =
            |n: usize| ExperimentsScreen::new((0..n).map(|i| flag(&i.to_string())).collect());
        // Fitting: the preferred y, the area grown to the whole content.
        assert_eq!(screen(10).layout(27.0, 600.0), (63.0, 105.0, 521.0));
        assert_eq!(screen(2).layout(27.0, 262.0), (63.0, 105.0, 185.0));
        // Not fitting: the column shifts up (6 at 262, 28 at 240) and the
        // area keeps its 130, ending at the footer's top.
        assert_eq!(screen(10).layout(27.0, 262.0), (57.0, 99.0, 229.0));
        assert_eq!(screen(10).layout(27.0, 240.0), (35.0, 77.0, 207.0));
        // Shorter than the contents: the column starts above the screen.
        assert_eq!(screen(10).layout(27.0, 150.0), (-55.0, -13.0, 117.0));
    }

    #[test]
    fn the_wheel_scrolls_by_ten_and_clamps_to_the_content() {
        let screen = ExperimentsScreen::new((0..20).map(|i| flag(&i.to_string())).collect());
        // No draw yet: the warning caches at 0 rows, so the grid starts at
        // 63+15=78 and a 262-high screen shows 151 of the 836 content.
        screen.wheel(-1.0, (480.0, 262.0));
        assert_eq!(screen.scroll.get().amount, 10.0);
        screen.wheel(-1000.0, (480.0, 262.0));
        assert_eq!(
            screen.scroll.get().amount,
            20.0 * FLAG_HEIGHT - ROW_SPACING - 151.0
        );
        screen.wheel(1000.0, (480.0, 262.0));
        assert_eq!(screen.scroll.get().amount, 0.0);
    }

    #[test]
    fn a_scrolled_switch_moves_up_by_the_scroll_amount() {
        let screen = ExperimentsScreen::new((0..3).map(|i| flag(&i.to_string())).collect());
        let mut scroll = screen.scroll.get();
        scroll.amount = FLAG_HEIGHT;
        screen.scroll.set(scroll);
        assert_eq!(screen.switch_rect(100.0, 480.0, 2).1, 100.0 + FLAG_HEIGHT);
    }

    #[test]
    fn selected_hidden_feature_is_not_a_switch() {
        let flags = repository_flags(
            std::path::Path::new("/nonexistent/horizon-test-assets"),
            &["hidden".into(), "visible".into()],
            &[feature("hidden", true), feature("visible", false)],
        );
        assert_eq!(
            flags
                .iter()
                .map(|f| (f.id.as_str(), f.enabled))
                .collect::<Vec<_>>(),
            [("visible", true)]
        );
    }
}
