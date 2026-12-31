//! The `Hud` overlays laid out as [`GuiDraw`] calls like
//! [`crate::hud_layout`]: status effect icons (`extractEffects`), titles and
//! the action bar (`extractTitle`, `extractOverlayMessage` and the title
//! timers of `Hud.tick`), the selected item name (`extractSelectedItemName`
//! and its `toolHighlightTimer`), boss bars (`BossHealthOverlay`), the jump
//! bar (`JumpableVehicleBar`), the scoreboard sidebar, item decorations
//! (`GuiGraphicsExtractor.itemDecorations`), the camera overlays, the
//! sleep overlay and the subtitles (`SubtitleOverlay`).
use crate::{
    font::Font,
    hud_layout::{Blend, GuiDraw, PoseOp, color_from_float, fill, multiply, white, width},
    text::{Style, Text},
};
use horizon_core::color::hsv_to_argb;
use mod_api::CameraOverlay;
use std::{borrow::Cow, cmp::Ordering, sync::Arc};

/// `graphics.text`: dropped when fully transparent.
fn text(out: &mut Vec<GuiDraw>, text: Text, x: i32, y: i32, color: u32, shadow: bool) {
    if color >> 24 != 0 {
        out.push(GuiDraw::Text {
            text,
            x,
            y,
            color,
            shadow,
        });
    }
}

/// `graphics.textWithBackdrop`; `background` is `Options.getBackgroundColor(0.0F)`.
pub fn text_with_backdrop(
    out: &mut Vec<GuiDraw>,
    t: Text,
    x: i32,
    y: i32,
    w: i32,
    color: u32,
    background: u32,
) {
    if background != 0 {
        // GuiGraphicsExtractor.textWithBackdrop adds two pixels around the
        // text's advance and the font's nine-pixel line height.
        out.push(fill(
            x - 2,
            y - 2,
            x + w + 2,
            y + 11,
            multiply(background, color),
        ));
    }
    text(out, t, x, y, color, true);
}

/// `Arrays.sort(T[], Comparator)` for the short arrays the HUD sorts. Its Javadoc
/// says it is adapted from Tim Peters's list sort for Python, and for fewer than 32
/// elements that sort is one run plus binary insertion, as Tim Peters describes it
/// in `listsort.txt` (CPython's `Objects/listsort.txt`): take the run at the start,
/// reversed in place when it is strictly descending, then insert each remaining
/// element by binary search after the elements equal to it, so the sort is stable.
/// The order of the comparisons matters because vanilla's comparator here is not a
/// total order. Longer arrays fall back to a stable sort.
pub fn java_sort<T>(a: &mut [T], cmp: impl Fn(&T, &T) -> Ordering) {
    let n = a.len();
    if n < 2 {
        return;
    }
    if n >= 32 {
        a.sort_by(cmp);
        return;
    }
    // The run at the start: strictly descending (then reversed) or non-descending.
    let mut run = 2;
    if cmp(&a[1], &a[0]) == Ordering::Less {
        while run < n && cmp(&a[run], &a[run - 1]) == Ordering::Less {
            run += 1;
        }
        a[..run].reverse();
    } else {
        while run < n && cmp(&a[run], &a[run - 1]) != Ordering::Less {
            run += 1;
        }
    }
    // Binary insertion of the rest, each element after the last one not greater.
    for start in run..n {
        let (mut left, mut right) = (0, start);
        while left < right {
            let mid = (left + right) / 2;
            if cmp(&a[start], &a[mid]) == Ordering::Less {
                right = mid;
            } else {
                left = mid + 1;
            }
        }
        a[left..=start].rotate_right(1);
    }
}

/// A `MobEffectInstance` as `extractEffects` sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectIcon {
    /// The effect id: vanilla's without namespace (`speed`), a mod's `<ns>:<path>`.
    pub id: String,
    /// `MobEffect.isBeneficial`.
    pub beneficial: bool,
    /// `IMobEffectExtension.getSortOrder`: `MobEffect.getColor` unless a content mod declared
    /// an order.
    pub sort_order: i32,
    pub ambient: bool,
    /// Remaining ticks, -1 for infinite.
    pub duration: i32,
    pub show_icon: bool,
}

impl From<&crate::effects::EffectInstance> for EffectIcon {
    fn from(effect: &crate::effects::EffectInstance) -> Self {
        let def = horizon_client_core::potions::effect(effect.id);
        Self {
            id: effect.id.to_owned(),
            beneficial: def
                .is_some_and(|d| d.category == horizon_client_core::potions::Category::Beneficial),
            sort_order: def.map_or(0, |d| d.sort_order),
            ambient: effect.ambient,
            duration: effect.duration,
            show_icon: effect.show_icon,
        }
    }
}

/// `MobEffectInstance.compareTo`, with NeoForge's sort order in the colour's place.
pub(crate) fn compare_effects(a: &EffectIcon, o: &EffectIcon) -> Ordering {
    if (a.duration <= 32147 || o.duration <= 32147) && !(a.ambient && o.ambient) {
        a.ambient
            .cmp(&o.ambient)
            .then((a.duration == -1).cmp(&(o.duration == -1)))
            .then(a.duration.cmp(&o.duration))
            .then(a.sort_order.cmp(&o.sort_order))
    } else {
        a.ambient
            .cmp(&o.ambient)
            .then(a.sort_order.cmp(&o.sort_order))
    }
}

/// `Hud.extractEffects`: `effects` in `getActiveEffects` order; `demo` moves
/// the icons below the demo timer.
pub fn effects(w: i32, demo: bool, effects: &[EffectIcon]) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    let mut sorted: Vec<&EffectIcon> = effects.iter().collect();
    // Ordering.natural().reverse().sortedCopy.
    java_sort(&mut sorted, |a, b| compare_effects(b, a));
    let (mut beneficial, mut harmful) = (0, 0);
    for e in sorted.into_iter().filter(|e| e.show_icon) {
        let mut x = w;
        let mut y = 1 + if demo { 15 } else { 0 };
        if e.beneficial {
            beneficial += 1;
            x -= 25 * beneficial;
        } else {
            harmful += 1;
            x -= 25 * harmful;
            y += 26;
        }
        let mut alpha = 1.0f32;
        let background = if e.ambient {
            "hud/effect_background_ambient"
        } else {
            if e.duration != -1 && e.duration <= 200 {
                let remaining = e.duration;
                let used = 10 - remaining / 20;
                alpha = (remaining as f32 / 10.0 / 5.0 * 0.5).clamp(0.0, 0.5)
                    + horizon_core::geometry::trig::cos(f64::from(
                        remaining as f32 * std::f32::consts::PI / 5.0,
                    )) * (used as f32 / 10.0 * 0.25).clamp(0.0, 0.25);
                alpha = alpha.clamp(0.0, 1.0);
            }
            "hud/effect_background"
        };
        out.push(GuiDraw::Sprite {
            sprite: Cow::Borrowed(background),
            x,
            y,
            w: 24,
            h: 24,
            region: None,
            color: crate::hud_layout::WHITE,
            blend: crate::hud_layout::Blend::Textured,
        });
        out.push(GuiDraw::Sprite {
            sprite: Cow::Owned(horizon_client_core::potions::sprite(&e.id)),
            x: x + 3,
            y: y + 3,
            w: 18,
            h: 18,
            region: None,
            color: white(alpha),
            blend: crate::hud_layout::Blend::Textured,
        });
    }
    out
}

/// The saving indicator: `Hud.tickAutosaveIndicator` fades a value towards 1
/// while the server is saving and `extractSavingIndicator` draws the text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SavingIndicator {
    last: f32,
    value: f32,
}
impl SavingIndicator {
    /// `Hud.tickAutosaveIndicator`: `Mth.lerp(0.2F, value, saving ? 1 : 0)`.
    pub fn tick(&mut self, saving: bool) {
        self.last = self.value;
        self.value += (if saving { 1.0 } else { 0.0 } - self.value) * 0.2;
    }
    /// `Hud.extractSavingIndicator` without the option check: the text in the
    /// bottom right corner.
    pub fn draw(
        &self,
        w: i32,
        h: i32,
        partial: f32,
        font: &Font,
        label: Text,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        if self.value <= 0.0 && self.last <= 0.0 {
            return out;
        }
        let fade = (self.last + (self.value - self.last) * partial).clamp(0.0, 1.0);
        let alpha = (255.0 * fade).floor() as u32;
        if alpha > 0 {
            let label_width = width(font, &label);
            let color = crate::hud_layout::argb(alpha, 255, 255, 255);
            text_with_backdrop(
                &mut out,
                label,
                w - label_width - 5,
                h - 9 - 5,
                label_width,
                color,
                background,
            );
        }
        out
    }
}

/// Titles and the action bar: `Hud.title`, `subtitle`, `titleTime`, the
/// fade times and `overlayMessageString` / `overlayMessageTime`.
#[derive(Clone, Debug, PartialEq)]
pub struct Titles {
    pub title: Option<Text>,
    pub subtitle: Option<Text>,
    pub time: i32,
    pub fade_in: i32,
    pub stay: i32,
    pub fade_out: i32,
    pub overlay: Option<Text>,
    pub overlay_time: i32,
    /// `animateOverlayMessageColor`: the "Now Playing" rainbow.
    pub overlay_animated: bool,
}
impl Default for Titles {
    fn default() -> Self {
        Self {
            title: None,
            subtitle: None,
            time: 0,
            fade_in: 10,
            stay: 70,
            fade_out: 20,
            overlay: None,
            overlay_time: 0,
            overlay_animated: false,
        }
    }
}
impl Titles {
    /// `setTitle`.
    pub fn set_title(&mut self, title: Text) {
        self.title = Some(title);
        self.time = self.total_time();
    }
    /// The full title duration. Wrapping, as vanilla's Java `int` sum is: a
    /// mod or server may set times near `i32::MAX`, and the sum must not
    /// panic in checked builds.
    fn total_time(&self) -> i32 {
        self.fade_in
            .wrapping_add(self.stay)
            .wrapping_add(self.fade_out)
    }
    /// `setSubtitle`.
    pub fn set_subtitle(&mut self, subtitle: Text) {
        self.subtitle = Some(subtitle);
    }
    /// `setTimes`: negative values keep the current time.
    pub fn set_times(&mut self, fade_in: i32, stay: i32, fade_out: i32) {
        if fade_in >= 0 {
            self.fade_in = fade_in;
        }
        if stay >= 0 {
            self.stay = stay;
        }
        if fade_out >= 0 {
            self.fade_out = fade_out;
        }
        if self.time > 0 {
            self.time = self.total_time();
        }
    }
    /// `clearTitles`.
    pub fn clear(&mut self) {
        self.title = None;
        self.subtitle = None;
        self.time = 0;
    }
    /// `resetTitleTimes`.
    pub fn reset_times(&mut self) {
        (self.fade_in, self.stay, self.fade_out) = (10, 70, 20);
    }
    /// `setOverlayMessage`.
    pub fn set_overlay(&mut self, text: Text, animate: bool) {
        self.overlay = Some(text);
        self.overlay_time = 60;
        self.overlay_animated = animate;
    }
    /// The title and action bar part of `Hud.tick`.
    pub fn tick(&mut self) {
        if self.overlay_time > 0 {
            self.overlay_time -= 1;
        }
        if self.time > 0 {
            self.time -= 1;
            if self.time <= 0 {
                self.title = None;
                self.subtitle = None;
            }
        }
    }
    /// `Hud.extractOverlayMessage`: the action bar keeps its place however
    /// tall the health, food, air and mount rows above the hotbar are.
    pub fn overlay_message(
        &self,
        w: i32,
        h: i32,
        partial: f32,
        font: &Font,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let Some(message) = &self.overlay else {
            return out;
        };
        if self.overlay_time <= 0 {
            return out;
        }
        let t = self.overlay_time as f32 - partial;
        let alpha = ((t * 255.0 / 20.0) as i32).min(255);
        if alpha > 0 {
            let message = message.resolve_legacy();
            // `Hud.extractOverlayMessage` translates to `guiHeight - 68`, a
            // constant the bars above the hotbar never move.
            out.push(GuiDraw::Push(vec![PoseOp::Translate(
                (w / 2) as f32,
                (h - 68) as f32,
            )]));
            let color = if self.overlay_animated {
                hsv_to_argb(t / 50.0, 0.7, 0.6, alpha as u32)
            } else {
                crate::hud_layout::argb(alpha as u32, 255, 255, 255)
            };
            let width = width(font, &message);
            text_with_backdrop(&mut out, message, -width / 2, -4, width, color, background);
            out.push(GuiDraw::Pop);
        }
        out
    }
    /// `Hud.extractTitle`.
    pub fn title(
        &self,
        w: i32,
        h: i32,
        partial: f32,
        font: &Font,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let Some(title) = &self.title else {
            return out;
        };
        if self.time <= 0 {
            return out;
        }
        let t = self.time as f32 - partial;
        let mut alpha = 255;
        if self.time > self.fade_out.wrapping_add(self.stay) {
            let time = self.total_time() as f32 - t;
            alpha = (time * 255.0 / self.fade_in as f32) as i32;
        }
        if self.time <= self.fade_out {
            alpha = (t * 255.0 / self.fade_out as f32) as i32;
        }
        let alpha = alpha.clamp(0, 255);
        if alpha > 0 {
            let title = title.resolve_legacy();
            out.push(GuiDraw::Push(vec![PoseOp::Translate(
                (w / 2) as f32,
                (h / 2) as f32,
            )]));
            out.push(GuiDraw::Push(vec![PoseOp::Scale(4.0, 4.0)]));
            let title_width = width(font, &title);
            let color = crate::hud_layout::argb(alpha as u32, 255, 255, 255);
            text_with_backdrop(
                &mut out,
                title,
                -title_width / 2,
                -10,
                title_width,
                color,
                background,
            );
            out.push(GuiDraw::Pop);
            if let Some(subtitle) = &self.subtitle {
                let subtitle = subtitle.resolve_legacy();
                out.push(GuiDraw::Push(vec![PoseOp::Scale(2.0, 2.0)]));
                let subtitle_width = width(font, &subtitle);
                text_with_backdrop(
                    &mut out,
                    subtitle,
                    -subtitle_width / 2,
                    5,
                    subtitle_width,
                    color,
                    background,
                );
                out.push(GuiDraw::Pop);
            }
            out.push(GuiDraw::Pop);
        }
        out
    }
}

/// The selected item as `Hud.tick` compares it: its item id and hover name.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldName {
    pub item: String,
    /// `ItemStack.getHoverName`.
    pub hover_name: Text,
    /// `getRarity().color()`.
    pub rarity_color: u32,
    /// The stack has `CUSTOM_NAME`.
    pub custom_name: bool,
}
impl HeldName {
    /// The name as `Hud.extractSelectedItemName` draws it: the hover name in
    /// its rarity colour, italic when the stack has a custom name.
    pub fn styled(&self) -> Text {
        let name = self.hover_name.clone().with_color(self.rarity_color);
        if !self.custom_name {
            return name;
        }
        name.with_style(&Style {
            italic: Some(true),
            ..Style::default()
        })
    }
}

/// `Hud.toolHighlightTimer` and `lastToolHighlight`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolHighlight {
    pub timer: i32,
    pub last: Option<HeldName>,
    /// A part's `highlight_tip` for `last`, asked each tick the name shows:
    /// drawn in place of `last`'s styled name. It never restarts the timer.
    pub tip: Option<Text>,
}
impl ToolHighlight {
    /// The selected-item part of `Hud.tick`; `display_time` is the
    /// `notificationDisplayTime` option.
    pub fn tick(&mut self, selected: Option<HeldName>, display_time: f64) {
        match &selected {
            None => self.timer = 0,
            Some(s) => {
                let changed = self
                    .last
                    .as_ref()
                    .is_none_or(|l| l.item != s.item || l.hover_name != s.hover_name);
                if changed {
                    self.timer = (40.0 * display_time) as i32;
                } else if self.timer > 0 {
                    self.timer -= 1;
                }
            }
        }
        self.last = selected;
    }
    /// `Hud.extractSelectedItemName`; `can_hurt` is
    /// `gameMode.canHurtPlayer()` (survival and adventure). The name sits 59
    /// pixels above the bottom edge whatever the bars above the hotbar do,
    /// and 14 lower when the mode cannot hurt the player.
    pub fn draw(
        &self,
        w: i32,
        h: i32,
        can_hurt: bool,
        font: &Font,
        background: u32,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let Some(last) = &self.last else {
            return out;
        };
        if self.timer <= 0 {
            return out;
        }
        let name = self.tip.clone().unwrap_or_else(|| last.styled());
        let str_width = width(font, &name);
        let x = (w - str_width) / 2;
        let mut y = h - 59;
        if !can_hurt {
            y += 14;
        }
        let alpha = ((self.timer as f32 * 256.0 / 10.0) as i32).min(255);
        if alpha > 0 {
            let color = crate::hud_layout::argb(alpha as u32, 255, 255, 255);
            text_with_backdrop(&mut out, name, x, y, str_width, color, background);
        }
        out
    }
}

/// One `LerpingBossEvent` as `BossHealthOverlay` draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct BossBar {
    pub name: Text,
    /// `getProgress()` (the lerped value).
    pub progress: f32,
    /// `BossBarColor` ordinal: pink, blue, red, green, yellow, purple, white.
    pub color: usize,
    /// `BossBarOverlay` ordinal: progress, notched_6, _10, _12, _20.
    pub overlay: usize,
}
const BOSS_COLORS: [&str; 7] = ["pink", "blue", "red", "green", "yellow", "purple", "white"];
const BOSS_OVERLAYS: [&str; 5] = [
    "progress",
    "notched_6",
    "notched_10",
    "notched_12",
    "notched_20",
];

/// Where one boss bar is drawn: its top-left corner and the spacing to the
/// next bar's `y`, as `boss_overlay` asks its `place` callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BossBarPlace {
    pub x: i32,
    pub y: i32,
    pub increment: i32,
}

/// `BossHealthOverlay.extractRenderState`: the bars in event order, 19 pixels
/// apart from y = 12 until a third of the screen height. `place` is asked for
/// each bar (its index in `bars`) and may move it or change the spacing to the
/// next; it returns false to skip drawing it, the spacing still applied.
pub fn boss_overlay(
    w: i32,
    h: i32,
    bars: &[BossBar],
    font: &Font,
    mut place: impl FnMut(usize, &mut BossBarPlace) -> bool,
) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    let mut y_offset = 12;
    for (index, bar) in bars.iter().enumerate() {
        let mut at = BossBarPlace {
            x: w / 2 - 91,
            y: y_offset,
            increment: 10 + 9,
        };
        if place(index, &mut at) {
            let (x_left, y) = (at.x, at.y);
            let part = |out: &mut Vec<GuiDraw>, width: i32, kind: &str| {
                let sprite = |name: String| GuiDraw::Sprite {
                    sprite: Cow::Owned(format!("boss_bar/{name}_{kind}")),
                    x: x_left,
                    y,
                    w: width,
                    h: 5,
                    region: Some([182, 5, 0, 0]),
                    color: crate::hud_layout::WHITE,
                    blend: crate::hud_layout::Blend::Textured,
                };
                out.push(sprite(BOSS_COLORS[bar.color].to_owned()));
                if bar.overlay != 0 {
                    out.push(sprite(BOSS_OVERLAYS[bar.overlay].to_owned()));
                }
            };
            part(&mut out, 182, "background");
            let progress = crate::hud_layout::lerp_discrete(bar.progress, 0, 182);
            if progress > 0 {
                part(&mut out, progress, "progress");
            }
            let name = bar.name.resolve_legacy();
            let width = width(font, &name);
            // The title stays centred over the bar wherever it is moved. A mod may
            // have written any i32, so saturate rather than overflow.
            text(
                &mut out,
                name,
                x_left.saturating_add(91).saturating_sub(width / 2),
                y.saturating_sub(9),
                crate::hud_layout::WHITE,
                true,
            );
        }
        y_offset = y_offset.saturating_add(at.increment);
        if y_offset >= h / 3 {
            break;
        }
    }
    out
}

/// `BossHealthOverlay`'s first bar's top edge, in GUI px (its name sits 9 px above).
pub const BOSS_BAR_TOP: i32 = 12;
/// `BossHealthOverlay`'s step from one bar to the next, in GUI px (`10 + 9`).
pub const BOSS_BAR_STEP: i32 = 10 + 9;
/// A boss bar's sprite height, in GUI px.
pub const BOSS_BAR_HEIGHT: i32 = 5;
/// A boss bar's sprite width, in GUI px; it is centred on the view.
pub const BOSS_BAR_WIDTH: i32 = 182;
/// Half the hotbar's width, in GUI px (`Hud`'s `screenWidth / 2 - 91`): the status rows above it
/// span the same.
pub const HOTBAR_HALF_WIDTH: i32 = 91;

/// How many of `n` boss bars `BossHealthOverlay.extractRenderState` draws on a view `h` GUI px
/// tall: it stops once the next bar's top reaches a third of the height (integer division,
/// as vanilla's `guiHeight() / 3`), but always draws the first.
pub fn boss_bars_drawn(h: i32, n: usize) -> usize {
    let mut drawn = 0;
    let mut y = BOSS_BAR_TOP;
    while drawn < n {
        drawn += 1;
        y += BOSS_BAR_STEP;
        if y >= h / 3 {
            break;
        }
    }
    drawn
}

/// The bottom edge, in GUI px from the view's top, of the last of `n` boss bars a view `h` GUI
/// px tall shows (`boss_overlay`'s layout); 0 when there are none. Names sit above their bar,
/// so nothing of the overlay reaches below this.
pub fn boss_bars_bottom(h: i32, n: usize) -> i32 {
    match boss_bars_drawn(h, n) {
        0 => 0,
        k => BOSS_BAR_TOP + BOSS_BAR_STEP * (k as i32 - 1) + BOSS_BAR_HEIGHT,
    }
}

/// `JumpableVehicleBar.extractBackground`: `cooldown` is the mount's jump
/// cooldown and `scale` the player's `getJumpRidingScale()`.
pub fn jump_bar(w: i32, h: i32, cooldown: i32, scale: f32) -> Vec<GuiDraw> {
    let (left, top) = ((w - 182) / 2, h - 24 - 5);
    let sprite = |name: &'static str, width: i32, region: Option<[i32; 4]>| GuiDraw::Sprite {
        sprite: Cow::Borrowed(name),
        x: left,
        y: top,
        w: width,
        h: 5,
        region,
        color: crate::hud_layout::WHITE,
        blend: crate::hud_layout::Blend::Textured,
    };
    let mut out = vec![sprite("hud/jump_bar_background", 182, None)];
    if cooldown > 0 {
        out.push(sprite("hud/jump_bar_cooldown", 182, None));
    } else {
        let progress = crate::hud_layout::lerp_discrete(scale, 0, 182);
        if progress > 0 {
            out.push(sprite(
                "hud/jump_bar_progress",
                progress,
                Some([182, 5, 0, 0]),
            ));
        }
    }
    out
}

/// `String.CASE_INSENSITIVE_ORDER` over UTF-16 code units.
pub fn compare_ignore_case(a: &str, b: &str) -> Ordering {
    fn single(mut it: impl Iterator<Item = char>, c: char) -> char {
        match (it.next(), it.next()) {
            (Some(m), None) => m,
            _ => c,
        }
    }
    let unit = |u: u16| char::from_u32(u32::from(u));
    // No UTF-16 buffers: the sidebar sorts while scanning large lobby boards,
    // and one allocation per comparison dominated that scan (#27216).
    let (mut x, mut y) = (a.encode_utf16(), b.encode_utf16());
    loop {
        let (p, q) = match (x.next(), y.next()) {
            (Some(p), Some(q)) => (p, q),
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        };
        if p == q {
            continue;
        }
        let (Some(c1), Some(c2)) = (unit(p), unit(q)) else {
            return p.cmp(&q);
        };
        let (u1, u2) = (single(c1.to_uppercase(), c1), single(c2.to_uppercase(), c2));
        if u1 != u2 {
            let (l1, l2) = (single(u1.to_lowercase(), u1), single(u2.to_lowercase(), u2));
            if l1 != l2 {
                return (l1 as u32).cmp(&(l2 as u32));
            }
        }
    }
}

/// The sidebar's top 15 visible scores: `SCORE_DISPLAY_ORDER`, highest value
/// first, then owners case-insensitively; equal owners keep holder order as
/// vanilla's stable sort does. Scanning the borrowed scores keeps only 15
/// entries instead of cloning and sorting a whole lobby board (#27216).
fn sidebar_entries<'a>(
    board: &'a crate::scoreboard::Scoreboard,
    objective: &'a str,
) -> Vec<(&'a str, &'a crate::scoreboard::Score)> {
    let mut entries: Vec<(&'a str, &'a crate::scoreboard::Score)> = Vec::with_capacity(16);
    for (owner, score) in board.scores_for(objective) {
        if owner.starts_with('#') {
            continue;
        }
        let at = entries.partition_point(|&(o, s)| {
            s.value > score.value
                || (s.value == score.value && compare_ignore_case(o, owner) != Ordering::Greater)
        });
        if at < 15 {
            entries.insert(at, (owner, score));
            if entries.len() > 15 {
                entries.pop();
            }
        }
    }
    entries
}

/// One row of the scoreboard sidebar as `Hud.displayScoreboardSidebar` draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarLine {
    /// The score's display name, else the holder's name, with its team's prefix, suffix and colour.
    pub name: Text,
    /// The value after the score's or the objective's number format; empty for a blank one.
    pub score: Text,
    /// The score's value.
    pub value: i32,
}

/// What `Hud.displayScoreboardSidebar` draws for `objective`: its title and its rows top to
/// bottom (hidden `#` holders left out, at most 15), with legacy `§` codes resolved as the font
/// draws them.
pub fn sidebar_contents(
    board: &crate::scoreboard::Scoreboard,
    objective: &crate::scoreboard::Objective,
) -> (Text, Vec<SidebarLine>) {
    sidebar_contents_from_entries(board, objective, &sidebar_entries(board, &objective.name))
}

/// [`sidebar_contents`] with the top-15 entries already selected, so a caller
/// that derived them for validation does not scan the holders twice.
fn sidebar_contents_from_entries(
    board: &crate::scoreboard::Scoreboard,
    objective: &crate::scoreboard::Objective,
    entries: &[(&str, &crate::scoreboard::Score)],
) -> (Text, Vec<SidebarLine>) {
    use crate::scoreboard::NumberFormat;
    let format = objective.format_or_default(NumberFormat::sidebar_default());
    // Font draws each literal through StringDecomposer.iterateFormatted:
    // legacy `§` codes style what follows and are not drawn.
    let lines = entries
        .iter()
        .map(|&(owner, score)| {
            let owner_name = match &score.display {
                Some(display) => crate::scoreboard::comp_text(display),
                None => Text::untrusted(owner.to_owned()),
            };
            let name = match board.players_team(owner) {
                Some(team) => team.formatted_name(owner_name),
                None => owner_name,
            }
            .resolve_legacy();
            let value = score
                .number_format
                .as_ref()
                .unwrap_or(&format)
                .format(score.value)
                .resolve_legacy();
            SidebarLine {
                name,
                score: value,
                value: score.value,
            }
        })
        .collect();
    (objective.display_text().resolve_legacy(), lines)
}

/// `Hud.displayScoreboardSidebar` for `objective`; `background` and
/// `header` are `Options.getBackgroundColor(0.3F)` and `(0.4F)`.
pub fn sidebar(
    w: i32,
    h: i32,
    board: &crate::scoreboard::Scoreboard,
    objective: &crate::scoreboard::Objective,
    font: &Font,
    background: u32,
    header: u32,
) -> Vec<GuiDraw> {
    let contents = sidebar_contents(board, objective);
    sidebar_draws(w, h, contents, font, background, header)
}

/// [`sidebar`] with the title and lines already taken from [`sidebar_contents`].
pub fn sidebar_draws(
    w: i32,
    h: i32,
    (title, lines): (Text, Vec<SidebarLine>),
    font: &Font,
    background: u32,
    header: u32,
) -> Vec<GuiDraw> {
    let rows: Vec<(Text, Text, i32)> = lines
        .into_iter()
        .map(|line| {
            let score_width = width(font, &line.score);
            (line.name, line.score, score_width)
        })
        .collect();
    let title_width = width(font, &title);
    let spacer = font.width(": ") as i32;
    let mut biggest = title_width;
    for (name, _, score_width) in &rows {
        let extra = if *score_width > 0 {
            spacer + score_width
        } else {
            0
        };
        biggest = biggest.max(width(font, name) + extra);
    }
    let count = rows.len() as i32;
    let height = count * 9;
    let bottom = h / 2 + height / 3;
    let left = w - biggest - 3;
    let right = w - 3 + 2;
    let header_y = bottom - count * 9;
    let mut out = vec![
        fill(left - 2, header_y - 9 - 1, right, header_y - 1, header),
        fill(left - 2, header_y - 1, right, bottom, background),
    ];
    let white = crate::hud_layout::WHITE;
    text(
        &mut out,
        title,
        left + biggest / 2 - title_width / 2,
        header_y - 9,
        white,
        false,
    );
    for (i, (name, score, score_width)) in rows.into_iter().enumerate() {
        let y = bottom - (count - i as i32) * 9;
        text(&mut out, name, left, y, white, false);
        text(&mut out, score, right - score_width, y, white, false);
    }
    out
}

/// Value-keyed cache of one displayed sidebar objective's draws. The key
/// material is re-derived from the board on every call and compared, the way
/// `EntityHolderCache` does in the game's scoreboard module, so direct edits
/// to the public scoreboard fields cannot go stale. A hit hands out the
/// shared draws — [`crate::tab_list`] shares its layout draws the same way —
/// instead of rebuilding every row's text and re-measuring it each frame.
/// Callers bypass the cache while the `DrawnText` hook has listeners, so
/// listeners keep observing per-frame text.
#[derive(Default)]
pub struct SidebarCache {
    entry: Option<(SidebarKey, Arc<[GuiDraw]>)>,
}

/// Everything [`sidebar_contents`] and [`sidebar_draws`] read, owned so the
/// comparison against the freshly derived board state allocates nothing.
struct SidebarKey {
    objective: String,
    display_name: crate::scoreboard::Comp,
    number_format: Option<crate::scoreboard::NumberFormat>,
    /// The top-15 entries, in draw order.
    rows: Vec<(String, crate::scoreboard::Score)>,
    /// Per row owner, the team material `formatted_name` reads.
    teams: Vec<
        Option<(
            crate::scoreboard::Comp,
            crate::scoreboard::Comp,
            Option<String>,
        )>,
    >,
    lang_generation: u64,
    font_epoch: u64,
    /// Window size and the two background colours.
    surface: (i32, i32, u32, u32),
}

impl SidebarCache {
    /// The draws for `objective` as currently displayed, rebuilding only when
    /// something the output depends on changed since the last call.
    pub fn draws(
        &mut self,
        board: &crate::scoreboard::Scoreboard,
        objective: &crate::scoreboard::Objective,
        font: &Font,
        w: i32,
        h: i32,
        background: u32,
        header: u32,
        lang_generation: u64,
    ) -> Arc<[GuiDraw]> {
        let font_epoch = font.epoch();
        let surface = (w, h, background, header);
        let entries = sidebar_entries(board, &objective.name);
        // A hit already passed both size checks and excludes live components.
        if let Some((key, draws)) = &self.entry
            && key.objective == objective.name
            && key.display_name == objective.display_name
            && key.number_format == objective.number_format
            && key.lang_generation == lang_generation
            && key.font_epoch == font_epoch
            && key.surface == surface
            && key.rows.len() == entries.len()
            && key.teams.len() == entries.len()
            && key.rows.iter().zip(&entries).all(
                |((owner, score), (current_owner, current_score))| {
                    owner.as_str() == *current_owner && score == *current_score
                },
            )
            && key.teams.iter().zip(&entries).all(|(kept, (owner, _))| {
                match (kept, board.players_team(owner)) {
                    (None, None) => true,
                    (Some((prefix, suffix, color)), Some(team)) => {
                        *prefix == team.prefix && *suffix == team.suffix && *color == team.color
                    }
                    _ => false,
                }
            })
        {
            return Arc::clone(draws);
        }

        self.entry = None;
        let draws: Arc<[GuiDraw]> = sidebar_draws(
            w,
            h,
            sidebar_contents_from_entries(board, objective, &entries),
            font,
            background,
            header,
        )
        .into();
        // Bound both sides independently: a small component can expand into
        // many styled spans. Oversized sidebars still draw in full this frame.
        let mut drawn_left = 64 * 1024;
        if sidebar_inputs_fit(board, objective, &entries)
            && draws.iter().all(|draw| match draw {
                GuiDraw::Text { text, .. } => {
                    crate::scoreboard::cache_size::drawn_fits(text, &mut drawn_left)
                }
                _ => true,
            })
        {
            let key = SidebarKey {
                objective: objective.name.clone(),
                display_name: objective.display_name.clone(),
                number_format: objective.number_format.clone(),
                rows: entries
                    .iter()
                    .map(|(owner, score)| ((*owner).to_owned(), (*score).clone()))
                    .collect(),
                teams: entries
                    .iter()
                    .map(|(owner, _)| {
                        board.players_team(owner).map(|team| {
                            (team.prefix.clone(), team.suffix.clone(), team.color.clone())
                        })
                    })
                    .collect(),
                lang_generation,
                font_epoch,
                surface,
            };
            self.entry = Some((key, Arc::clone(&draws)));
        }
        draws
    }
}

/// Charge the whole key before cloning any of it. A team shared by all
/// fifteen rows costs fifteen copies of its affixes.
fn sidebar_inputs_fit(
    board: &crate::scoreboard::Scoreboard,
    objective: &crate::scoreboard::Objective,
    entries: &[(&str, &crate::scoreboard::Score)],
) -> bool {
    use crate::scoreboard::{NumberFormat, cache_size::fits};

    fn component(c: &crate::scoreboard::Comp, left: &mut usize) -> bool {
        fits(c, left) && !has_live_state(c)
    }

    fn format_fits(format: &Option<NumberFormat>, left: &mut usize) -> bool {
        match format {
            Some(NumberFormat::Fixed(c) | NumberFormat::Styled(c)) => component(c, left),
            _ => true,
        }
    }

    let Some(mut left) = (16 * 1024usize).checked_sub(objective.name.len()) else {
        return false;
    };
    component(&objective.display_name, &mut left)
        && format_fits(&objective.number_format, &mut left)
        && entries.iter().all(|(owner, score)| {
            let team = board.players_team(owner);
            let color = team.and_then(|t| t.color.as_ref()).map_or(0, String::len);
            let Some(rest) = left.checked_sub(owner.len() + color) else {
                return false;
            };
            left = rest;
            score
                .display
                .as_ref()
                .is_none_or(|c| component(c, &mut left))
                && format_fits(&score.number_format, &mut left)
                && team.is_none_or(|t| {
                    component(&t.prefix, &mut left) && component(&t.suffix, &mut left)
                })
        })
}

/// True when a component tree resolves through state outside the cache key:
/// key bindings (`keybind`, resolved through `key_display` when the value is
/// a string) and inline objects (player profiles, atlas sprites), detected
/// with `inline_object_fields` itself so the walk cannot drift from the
/// decoder. Such text must be rebuilt every call rather than served from the
/// cache. `selector` resolves to its literal string and `nbt` gets no
/// contents hook on this path, so both are deterministic.
fn has_live_state(c: &crate::scoreboard::Comp) -> bool {
    match c {
        serde_json::Value::Array(list) => list.iter().any(has_live_state),
        serde_json::Value::Object(o) => {
            o.get("keybind")
                .and_then(serde_json::Value::as_str)
                .is_some()
                || crate::component::inline_object_fields(o).is_some()
                || o.values().any(has_live_state)
        }
        _ => false,
    }
}

/// What `GuiGraphicsExtractor.itemDecorations` draws over a stack.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemDecorations {
    pub count: u32,
    /// The text shown instead of the count, if any.
    pub count_text: Option<String>,
    /// The count's ARGB colour, if not vanilla's white.
    pub count_color: Option<u32>,
    /// Draw a count of three digits and more smaller, to fit the slot: for a Horizon server's menu icons
    /// ([`item_decorations`]).
    pub shrink_wide_count: bool,
    /// `isBarVisible`: `getBarWidth` and `getBarColor` (RGB).
    pub bar: Option<(i32, u32)>,
    /// `ItemCooldowns.getCooldownPercent` of the stack.
    pub cooldown: f32,
}

/// `Item.getBarWidth` and `getBarColor` for a damaged stack (`isDamaged`).
pub fn damage_bar(damage: i32, max_damage: i32) -> Option<(i32, u32)> {
    horizon_items::properties::damage_bar(damage, max_damage).map(|bar| (bar.width, bar.color))
}

/// `GuiGraphicsExtractor.itemDecorations` for a non-empty stack at (x, y):
/// the durability bar, the cooldown shade and the count.
pub fn item_decorations(x: i32, y: i32, d: &ItemDecorations, font: &Font) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    item_decorations_into(x, y, d.clone(), font, &mut out);
    out
}

/// Append stock decorations, handing the count string directly to the text command.
pub fn item_decorations_into(
    x: i32,
    y: i32,
    d: ItemDecorations,
    font: &Font,
    out: &mut Vec<GuiDraw>,
) {
    if let Some((width, color)) = d.bar {
        let (left, top) = (x + 2, y + 13);
        out.push(fill(left, top, left + 13, top + 2, 0xFF00_0000));
        out.push(fill(left, top, left + width, top + 1, color | 0xFF00_0000));
    }
    if d.cooldown > 0.0 {
        let top = y + crate::hud_layout::floor(16.0 * (1.0 - d.cooldown));
        let bottom = top + crate::hud_layout::ceil(16.0 * d.cooldown);
        out.push(fill(x, top, x + 16, bottom, 0x7FFF_FFFF));
    }
    if d.count != 1 || d.count_text.is_some() {
        let numeric = d.count_text.is_none();
        let amount = d.count_text.unwrap_or_else(|| d.count.to_string());
        let w = font.width(&amount) as i32;
        let color = d.count_color.unwrap_or(crate::hud_layout::WHITE);
        // Three digits and more (a Horizon mod menu's shown count) shrink into the slot, towards its
        // corner. Vanilla draws such a count full size, so other servers' counts stay that way.
        let shrink = d.shrink_wide_count && numeric && d.count >= 100 && w > 16;
        let (mut left, mut top) = (x + 19 - 2 - w, y + 6 + 3);
        if shrink {
            let scale = 16.0 / w as f32;
            out.push(GuiDraw::Push(vec![
                PoseOp::Translate((x + 17) as f32, (y + 17) as f32),
                PoseOp::Scale(scale, scale),
            ]));
            (left, top) = (-w, -8);
        }
        text(out, Text::literal(amount), left, top, color, true);
        if shrink {
            out.push(GuiDraw::Pop);
        }
    }
}

/// Stock decoration layout and glyph storage reused across inventory and hotbar slots.
#[derive(Default)]
pub struct ItemDecorationScratch {
    draws: Vec<GuiDraw>,
    glyphs: crate::hud::HudGlyphScratch,
}

impl ItemDecorationScratch {
    /// Lay out at the origin so a fractional slot position is preserved through painting.
    pub fn paint(
        &mut self,
        batch: &mut crate::hud::HudBatch,
        atlas: &crate::hud::HudAtlas,
        at: [f32; 2],
        decorations: ItemDecorations,
    ) {
        item_decorations_into(0, 0, decorations, &atlas.font, &mut self.draws);
        crate::hud_layout::paint_translated_with_scratch(
            batch,
            atlas,
            &self.draws,
            at,
            &mut self.glyphs,
            None,
        );
        self.draws.clear();
    }
}

/// A full-screen `graphics.blit` of `textures/<texture>.png`.
fn screen_blit(
    w: i32,
    h: i32,
    texture: impl Into<Cow<'static, str>>,
    blend: Blend,
    color: u32,
) -> GuiDraw {
    GuiDraw::Blit {
        texture: texture.into(),
        blend,
        x: 0,
        y: 0,
        w,
        h,
        uv: [0.0, 0.0],
        src: [w, h],
        tex: [w, h],
        color,
    }
}

/// `Hud.extractVignette`: `brightness` is `vignetteBrightness` and
/// `border_warning` the world border warning strength (0 when far).
pub fn vignette(w: i32, h: i32, brightness: f32, border_warning: f32) -> GuiDraw {
    let brightness = brightness.clamp(0.0, 1.0);
    let color = if border_warning > 0.0 {
        let warning = border_warning.clamp(0.0, 1.0);
        let red = brightness * (1.0 - warning);
        let green_blue = brightness + (1.0 - brightness) * warning;
        color_from_float(1.0, red, green_blue, green_blue)
    } else {
        color_from_float(1.0, brightness, brightness, brightness)
    };
    screen_blit(w, h, "misc/vignette", Blend::Vignette, color)
}

/// The border warning strength of `extractVignette` for a camera
/// `distance` from a border with `warning_blocks`, `warning_time`, its
/// `lerp_speed` and how far its size still has to move.
pub fn border_warning(
    distance: f32,
    warning_blocks: i32,
    warning_time: i32,
    lerp_speed: f64,
    size_left: f64,
) -> f32 {
    let moving = (lerp_speed * f64::from(warning_time)).min(size_left.abs());
    let warning_distance = f64::from(warning_blocks).max(moving);
    if f64::from(distance) < warning_distance {
        1.0 - (f64::from(distance) / warning_distance) as f32
    } else {
        0.0
    }
}

/// `Hud.extractSpyglassOverlay`.
pub fn spyglass(w: i32, h: i32, scale: f32) -> Vec<GuiDraw> {
    let src = w.min(h) as f32;
    let ratio = (w as f32 / src).min(h as f32 / src) * scale;
    let width = crate::hud_layout::floor(src * ratio);
    let height = crate::hud_layout::floor(src * ratio);
    let left = (w - width) / 2;
    let top = (h - height) / 2;
    let (right, bottom) = (left + width, top + height);
    vec![
        GuiDraw::Blit {
            texture: Cow::Borrowed("misc/spyglass_scope"),
            blend: Blend::Textured,
            x: left,
            y: top,
            w: width,
            h: height,
            uv: [0.0, 0.0],
            src: [width, height],
            tex: [width, height],
            color: crate::hud_layout::WHITE,
        },
        fill(0, bottom, w, h, 0xFF00_0000),
        fill(0, 0, w, top, 0xFF00_0000),
        fill(0, top, left, bottom, 0xFF00_0000),
        fill(right, top, w, bottom, 0xFF00_0000),
    ]
}

/// `Hud.extractPortalOverlay`: `sprite` (the nether portal's particle
/// sprite) over the screen.
pub fn portal_overlay(w: i32, h: i32, intensity: f32, sprite: &str) -> GuiDraw {
    portal_blit(w, h, portal_alpha(intensity), sprite)
}

/// The opacity `extractPortalOverlay` gives a portal of this intensity.
fn portal_alpha(mut alpha: f32) -> f32 {
    if alpha < 1.0 {
        alpha *= alpha;
        alpha *= alpha;
        alpha = alpha * 0.8 + 0.2;
    }
    alpha
}

fn portal_blit(w: i32, h: i32, alpha: f32, sprite: &str) -> GuiDraw {
    GuiDraw::AtlasSprite {
        sprite: Cow::Owned(sprite.to_owned()),
        x: 0,
        y: 0,
        w,
        h,
        color: white(alpha),
    }
}

/// `Hud.extractConfusionOverlay`: the nausea swirl scaled about the centre.
pub fn confusion_overlay(w: i32, h: i32, strength: f32) -> Vec<GuiDraw> {
    let size = 2.0 + strength * (1.0 - 2.0);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    vec![
        GuiDraw::Push(vec![
            PoseOp::Translate(cx, cy),
            PoseOp::Scale(size, size),
            PoseOp::Translate(-cx, -cy),
        ]),
        screen_blit(
            w,
            h,
            "misc/nausea",
            Blend::Nausea,
            color_from_float(1.0, 0.2 * strength, 0.4 * strength, 0.2 * strength),
        ),
        GuiDraw::Pop,
    ]
}

/// What `Hud.extractCameraOverlays` reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraOverlays {
    /// `Options.vignette`: `vignetteBrightness` and the border warning strength.
    pub vignette: Option<(f32, f32)>,
    pub first_person: bool,
    /// `LocalPlayer.isScoping`.
    pub scoping: bool,
    /// `DeltaTracker.getGameTimeDeltaTicks`.
    pub game_time_delta: f32,
    /// `Equippable.cameraOverlay` textures (`misc/pumpkinblur`) of the worn
    /// items in `EquipmentSlot` order.
    pub equipment: Vec<String>,
    /// `getTicksFrozen` and `getPercentFrozen`.
    pub ticks_frozen: i32,
    pub percent_frozen: f32,
    /// The partial tick and `oPortalEffectIntensity` / `portalEffectIntensity`.
    pub partial: f32,
    pub portal: [f32; 2],
    /// `BlockStateModelSet.getParticleMaterial(Blocks.NETHER_PORTAL
    /// .defaultBlockState()).sprite()`.
    pub portal_sprite: String,
    /// `getEffectBlendFactor(NAUSEA, partial)` and `Options.screenEffectScale`.
    pub nausea: f32,
    pub screen_effect_scale: f32,
}

/// `Hud.update`: while scoping in first person, `scope_scale` (`Hud.scopeScale`)
/// eases towards 1.125 by half the frame's game ticks; otherwise it is 0.5.
pub fn update_scope_scale(
    scope_scale: &mut f32,
    first_person: bool,
    scoping: bool,
    game_time_delta: f32,
) {
    if first_person && scoping {
        *scope_scale += 0.5 * game_time_delta * (1.125 - *scope_scale);
    } else {
        *scope_scale = 0.5;
    }
}

/// Whether an overlay is drawn, and how opaque: given the overlay, its texture and vanilla's
/// opacity, `None` leaves it out.
pub type AskCameraOverlay<'a> = dyn FnMut(CameraOverlay, &str, f32) -> Option<f32> + 'a;

/// `ask`'s opacity for an overlay vanilla draws at `alpha`, kept in 0 to 1; vanilla's when the
/// answer is not a number.
pub fn camera_overlay_alpha(
    ask: &mut AskCameraOverlay<'_>,
    overlay: CameraOverlay,
    texture: &str,
    alpha: f32,
) -> Option<f32> {
    ask(overlay, texture, alpha).map(|a| if a.is_nan() { alpha } else { a.clamp(0.0, 1.0) })
}

/// [`spyglass`] at `alpha` times its opacity, the black around the scope included.
pub fn faded_spyglass(w: i32, h: i32, scale: f32, alpha: f32) -> Vec<GuiDraw> {
    let mut draws = spyglass(w, h, scale);
    if alpha < 1.0 {
        for draw in &mut draws {
            if let GuiDraw::Blit { color, .. } | GuiDraw::Fill { color, .. } = draw {
                *color = multiply(*color, white(alpha));
            }
        }
    }
    draws
}

/// `Hud.extractCameraOverlays`. The spyglass scope draws at `scope_scale` as
/// [`update_scope_scale`] left it.
pub fn camera_overlays(w: i32, h: i32, i: &CameraOverlays, scope_scale: &mut f32) -> Vec<GuiDraw> {
    camera_overlays_asked(w, h, i, scope_scale, &mut |_, _, alpha| Some(alpha))
}

/// [`camera_overlays`], asking `ask` about each overlay. The spyglass is left to whoever draws
/// it on the HUD, and the nausea swirl is not one `ask` hears of (`nausea_distortion_pre` is its).
pub fn camera_overlays_asked(
    w: i32,
    h: i32,
    i: &CameraOverlays,
    scope_scale: &mut f32,
    ask: &mut AskCameraOverlay<'_>,
) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    if let Some((brightness, warning)) = i.vignette
        && let Some(alpha) =
            camera_overlay_alpha(ask, CameraOverlay::Vignette, "misc/vignette", 1.0)
    {
        let mut draw = vignette(w, h, brightness, warning);
        // The vignette darkens by texture × colour, so its colour fades it, not its alpha.
        if alpha < 1.0
            && let GuiDraw::Blit { color, .. } = &mut draw
        {
            *color = multiply(*color, color_from_float(1.0, alpha, alpha, alpha));
        }
        out.push(draw);
    }
    if i.first_person {
        if i.scoping {
            out.extend(spyglass(w, h, *scope_scale));
        } else {
            for texture in &i.equipment {
                if let Some(alpha) =
                    camera_overlay_alpha(ask, CameraOverlay::Equipment, texture, 1.0)
                {
                    out.push(screen_blit(
                        w,
                        h,
                        texture.clone(),
                        Blend::Textured,
                        white(alpha),
                    ));
                }
            }
        }
    }
    if i.ticks_frozen > 0
        && let Some(alpha) = camera_overlay_alpha(
            ask,
            CameraOverlay::PowderSnow,
            "misc/powder_snow_outline",
            i.percent_frozen,
        )
    {
        out.push(screen_blit(
            w,
            h,
            "misc/powder_snow_outline",
            Blend::Textured,
            white(alpha),
        ));
    }
    let portal = i.portal[0] + i.partial * (i.portal[1] - i.portal[0]);
    if portal > 0.0 {
        if let Some(alpha) = camera_overlay_alpha(
            ask,
            CameraOverlay::Portal,
            &i.portal_sprite,
            portal_alpha(portal),
        ) {
            out.push(portal_blit(w, h, alpha, &i.portal_sprite));
        }
    } else if let Some(strength) = confusion_strength(i) {
        out.extend(confusion_overlay(w, h, strength));
    }
    out
}

/// The strength of the Nausea swirl [`camera_overlays`] draws: `None` when it draws none, a
/// portal's overlay showing or Distortion Effects at 100% included.
pub fn confusion_strength(i: &CameraOverlays) -> Option<f32> {
    let portal = i.portal[0] + i.partial * (i.portal[1] - i.portal[0]);
    (portal <= 0.0 && i.nausea > 0.0 && i.screen_effect_scale < 1.0)
        .then_some(i.nausea * (1.0 - i.screen_effect_scale))
}

/// `Hud.extractSleepOverlay`.
pub fn sleep_overlay(w: i32, h: i32, sleep_timer: i32) -> Vec<GuiDraw> {
    if sleep_timer <= 0 {
        return Vec::new();
    }
    let timer = sleep_timer as f32;
    let mut amount = timer / 100.0;
    if amount > 1.0 {
        amount = 1.0 - (timer - 100.0) / 10.0;
    }
    let color = (((220.0 * amount) as i32) << 24) as u32 | 0x10_1020;
    vec![fill(0, 0, w, h, color)]
}

// ---- subtitles (`SubtitleOverlay`) ------------------------------------------
//
// Closed captions for the sounds the player could hear, with direction arrows
// and a fade over the notification display time. Like vanilla, the overlay
// listens to the sound engine only from the frame that renders it with the
// "Show Subtitles" option on until a frame renders with it off; turning it
// off keeps the captions it has (they show again if the option comes back
// before they expire).

/// `SubtitleOverlay.DISPLAY_TIME` (milliseconds).
const DISPLAY_TIME: i64 = 3000;
/// `LOOPING_DISPLAY_FULL_BRIGHTNESS_TIME`: looping sounds stay at full brightness this long.
const LOOPING_FULL_BRIGHTNESS: i64 = 500;

#[derive(Clone, Copy, Debug, PartialEq)]
struct PlayedAt {
    location: [f64; 3],
    time: i64,
}
#[derive(Clone, Debug)]
struct Subtitle {
    /// The translation key of the sound event's subtitle (`Component.translatable`).
    key: String,
    range: f32,
    played: Vec<PlayedAt>,
    looping: bool,
}
fn distance_sqr(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    dx * dx + dy * dy + dz * dz
}
/// `Vec3.closerThan(pos, distance)`.
fn closer_than(a: [f64; 3], b: [f64; 3], range: f32) -> bool {
    let r = f64::from(range);
    distance_sqr(a, b) < r * r
}
/// `Vec3.equals`: `Double.compare` on each axis.
fn same_location(a: [f64; 3], b: [f64; 3]) -> bool {
    let bits = |v: f64| {
        if v.is_nan() {
            f64::NAN.to_bits()
        } else {
            v.to_bits()
        }
    };
    (0..3).all(|i| bits(a[i]) == bits(b[i]))
}
impl Subtitle {
    /// `getBestSubtitleCandidate`: the only play, else the latest in range
    /// (the farthest of equally recent ones; the first among full ties).
    fn best_candidate(&self, position: [f64; 3]) -> Option<PlayedAt> {
        match self.played.as_slice() {
            [] => None,
            [only] => Some(*only),
            many => many
                .iter()
                .filter(|p| closer_than(p.location, position, self.range))
                .fold(None, |best: Option<PlayedAt>, p| match best {
                    Some(b)
                        if b.time > p.time
                            || b.time == p.time
                                && distance_sqr(b.location, position).sqrt()
                                    >= distance_sqr(p.location, position).sqrt() =>
                    {
                        Some(b)
                    }
                    _ => Some(*p),
                }),
        }
    }
    fn refresh(&mut self, location: [f64; 3], now: i64) {
        self.played.retain(|p| !same_location(location, p.location));
        self.played.push(PlayedAt {
            location,
            time: now,
        });
    }
    fn audible_from(&self, camera: [f64; 3]) -> bool {
        if self.range.is_infinite() {
            return true;
        }
        self.best_candidate(camera)
            .is_some_and(|p| closer_than(camera, p.location, self.range))
    }
    fn purge_old_instances(&mut self, max_age: f64, now: i64) {
        self.played.retain(|p| ((now - p.time) as f64) <= max_age);
    }
    /// `getBrightness`: fades from 255 to 75 over the display time.
    fn brightness(&self, at: PlayedAt, multiplier: f64, now: i64) -> i32 {
        let full = if self.looping {
            LOOPING_FULL_BRIGHTNESS
        } else {
            0
        };
        let age = (now - at.time - full).max(0) as f32;
        let t = age / (((DISPLAY_TIME - full) as f64) * multiplier) as f32;
        let v = if t < 0.0 {
            255.0
        } else if t > 1.0 {
            75.0
        } else {
            255.0 + t * (75.0 - 255.0_f32)
        };
        v.floor() as i32
    }
}

/// What a frame needs to render the overlay: the sound listener, the
/// accessibility options and the GUI size.
#[derive(Clone, Copy, Debug)]
pub struct SubtitleFrame {
    /// `options.showSubtitles`.
    pub show: bool,
    /// `SoundManager.getListenerTransform`: position, forward and up.
    pub position: [f64; 3],
    pub forward: [f64; 3],
    pub up: [f64; 3],
    /// `options.notificationDisplayTime`.
    pub multiplier: f64,
    /// `options.getBackgroundColor(0.8F)` (ARGB, `Settings::text_background`).
    pub background: u32,
    pub width: i32,
    pub height: i32,
}
/// Milliseconds on a monotonic clock (`Util.getMillis`).
pub fn now_ms() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as i64
}
#[derive(Default)]
pub struct SubtitleOverlay {
    subtitles: Vec<Subtitle>,
    listening: bool,
}
impl SubtitleOverlay {
    /// Whether the overlay is one of the sound engine's listeners.
    pub fn listening(&self) -> bool {
        self.listening
    }
    /// `onPlaySound` for a sound the engine played while the overlay listens:
    /// a subtitle already listed (by its text) refreshes its location.
    pub fn on_play(
        &mut self,
        subtitle: Option<&str>,
        location: [f64; 3],
        range: f32,
        looping: bool,
        now: i64,
    ) {
        let Some(key) = subtitle else {
            return;
        };
        if let Some(s) = self.subtitles.iter_mut().find(|s| s.key == key) {
            s.refresh(location, now);
            return;
        }
        self.subtitles.push(Subtitle {
            key: key.to_owned(),
            range,
            played: vec![PlayedAt {
                location,
                time: now,
            }],
            looping,
        });
    }
    /// `extractRenderState`: starts or stops listening as the option says,
    /// forgets old plays and lays out the boxes at the bottom right.
    pub fn extract(&mut self, frame: &SubtitleFrame, font: &Font, now: i64) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        if self.listening != frame.show {
            self.listening = frame.show;
        }
        if !self.listening {
            return out;
        }
        let position = frame.position;
        let (f, u) = (frame.forward, frame.up);
        // ListenerTransform.right: forward x up.
        let right = [
            f[1] * u[2] - f[2] * u[1],
            f[2] * u[0] - f[0] * u[2],
            f[0] * u[1] - f[1] * u[0],
        ];
        let width_of = |t: &Text| width(font, t);
        let mut audible = Vec::new();
        let mut width = 0;
        for (i, s) in self.subtitles.iter_mut().enumerate() {
            if !s.played.is_empty() {
                s.purge_old_instances(3000.0 * frame.multiplier, now);
            }
            if s.audible_from(position) && !s.played.is_empty() {
                let text_value = Text::translate(&s.key, &[]);
                let text_width = width_of(&text_value);
                width = width.max(text_width);
                audible.push((i, text_width, text_value));
            }
        }
        if audible.is_empty() {
            return out;
        }
        let w = |s: &str| font.width(s) as i32;
        width += w("<") + w(" ") + w(">") + w(" ");
        let mut row = 0;
        for (i, text_width, text_value) in audible {
            let s = &self.subtitles[i];
            let Some(closest) = s.best_candidate(position) else {
                continue;
            };
            let mut delta = [
                closest.location[0] - position[0],
                closest.location[1] - position[1],
                closest.location[2] - position[2],
            ];
            // Vec3.normalize.
            let length = distance_sqr(delta, [0.0; 3]).sqrt();
            delta = if length < f64::from(1.0e-5_f32) {
                [0.0; 3]
            } else {
                delta.map(|v| v / length)
            };
            let dot = |a: [f64; 3]| a[0] * delta[0] + a[1] * delta[1] + a[2] * delta[2];
            let (rightness, forwardness) = (dot(right), dot(f));
            let in_view = forwardness > 0.5;
            let half_width = width / 2;
            let height = 9;
            let half_height = height / 2;
            let brightness = s.brightness(closest, frame.multiplier, now);
            out.push(GuiDraw::Push(vec![
                PoseOp::Translate(
                    frame.width as f32 - half_width as f32 * 1.0 - 2.0,
                    (frame.height - 35) as f32 - (row * (height + 1)) as f32 * 1.0,
                ),
                PoseOp::Scale(1.0, 1.0),
            ]));
            out.push(fill(
                -half_width - 1,
                -half_height - 1,
                half_width + 1,
                half_height + 1,
                frame.background,
            ));
            let b = brightness as u32 & 0xFF;
            let color = 0xFF00_0000 | b << 16 | b << 8 | b;
            if !in_view {
                if rightness > 0.0 {
                    text(
                        &mut out,
                        Text::literal(">"),
                        half_width - w(">"),
                        -half_height,
                        color,
                        true,
                    );
                } else if rightness < 0.0 {
                    text(
                        &mut out,
                        Text::literal("<"),
                        -half_width,
                        -half_height,
                        color,
                        true,
                    );
                }
            }
            text(
                &mut out,
                text_value,
                -text_width / 2,
                -half_height,
                color,
                true,
            );
            out.push(GuiDraw::Pop);
            row += 1;
        }
        out
    }
}

#[cfg(test)]
mod boss_overlay_tests;

#[cfg(test)]
mod subtitle_tests;

#[cfg(test)]
mod text_position_tests {
    use super::*;
    use crate::hud::Rect;
    use std::collections::HashMap;

    /// The missing-glyph metrics let these tests run without game assets.
    fn font() -> Font {
        Font::load(
            &horizon_assets::resource_source::ResourceSource::default(),
            &HashMap::new(),
            &[],
            (1, 1),
            (0, 0),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
        )
    }

    #[test]
    fn stock_item_decorations_skip_plain_slots_and_paint_count_last() {
        let f = font();
        let mut d = ItemDecorations {
            count: 1,
            ..Default::default()
        };
        assert!(item_decorations(0, 0, &d, &f).is_empty());

        d.bar = Some((7, 0x123456));
        d.cooldown = 0.25;
        d.count_text = Some("Max".into());
        d.count_color = Some(0xFFFF_FF00);
        assert_eq!(
            item_decorations(3, 5, &d, &f),
            [
                fill(5, 18, 18, 20, 0xFF00_0000),
                fill(5, 18, 12, 19, 0xFF12_3456),
                fill(3, 17, 19, 21, 0x7FFF_FFFF),
                GuiDraw::Text {
                    text: Text::literal("Max"),
                    x: 20 - f.width("Max") as i32,
                    y: 14,
                    color: 0xFFFF_FF00,
                    shadow: true,
                },
            ]
        );
    }

    #[test]
    fn reused_decorations_preserve_fractional_positions_without_replaying_the_last_slot() {
        let atlas = crate::hud::HudAtlas::fonts(&Default::default()).unwrap();
        let mut batch = crate::hud::HudBatch::scratch([64, 64]);
        let mut scratch = ItemDecorationScratch::default();
        scratch.paint(
            &mut batch,
            &atlas,
            [1.25, 2.5],
            ItemDecorations {
                count: 1,
                cooldown: 0.5,
                ..Default::default()
            },
        );
        let vertices = &batch.vertices;
        assert!(vertices.iter().any(|v| v.pos == [1.25, 10.5]));
        assert!(vertices.iter().any(|v| v.pos == [17.25, 18.5]));
        let painted = vertices.len();
        scratch.paint(
            &mut batch,
            &atlas,
            [19.25, 2.5],
            ItemDecorations {
                count: 1,
                ..Default::default()
            },
        );
        assert_eq!(batch.vertices.len(), painted);
    }

    #[test]
    fn only_a_horizon_numeric_count_shrinks_towards_the_slot_corner() {
        let f = font();
        let mut d = ItemDecorations {
            count: 12345,
            ..Default::default()
        };
        let w = f.width("12345") as i32;
        let stock = item_decorations(0, 0, &d, &f);
        assert!(matches!(&stock[..], [GuiDraw::Text { x, y: 9, .. }] if *x == 17 - w));
        d.shrink_wide_count = true;
        let scaled = item_decorations(0, 0, &d, &f);
        let scale = 16.0 / w as f32;
        assert!(matches!(
            &scaled[..],
            [GuiDraw::Push(ops), GuiDraw::Text { x, y: -8, .. }, GuiDraw::Pop]
                if *x == -w && ops[..] == [
                    PoseOp::Translate(17.0, 17.0),
                    PoseOp::Scale(scale, scale),
                ]
        ));
        d.count_text = Some("12345".into());
        assert_eq!(item_decorations(0, 0, &d, &f), stock);
    }

    #[test]
    fn a_live_subtitle_is_translated_and_recentred_when_the_language_changes() {
        let font = font();
        let mut overlay = SubtitleOverlay::default();
        let frame = SubtitleFrame {
            show: true,
            position: [0.0; 3],
            forward: [0.0, 0.0, 1.0],
            up: [0.0, 1.0, 0.0],
            multiplier: 1.0,
            background: 0,
            width: 320,
            height: 240,
        };
        let key = "subtitles.block.chest.open";
        overlay.on_play(Some(key), frame.forward, 16.0, false, 0);
        for (code, caption) in [("en_us", "Chest opens"), ("fr_fr", "Ouverture du coffre")] {
            let language = crate::lang::Language::of(code, [(key.into(), caption.into())]);
            let (draws, _) = crate::lang::scoped(language, || overlay.extract(&frame, &font, 1));
            let captions: Vec<_> = draws
                .iter()
                .filter_map(|draw| match draw {
                    GuiDraw::Text { text, x, .. } => Some((text.plain(), *x)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                captions,
                [(caption.to_owned(), -(font.width(caption) as i32) / 2)]
            );
        }
    }

    fn held() -> HeldName {
        HeldName {
            item: "minecraft:stone".into(),
            hover_name: Text::literal("Stone"),
            rarity_color: 0xFFFF_FFFF,
            custom_name: false,
        }
    }

    fn text_top(draws: &[GuiDraw]) -> Option<i32> {
        draws.iter().find_map(|d| match d {
            GuiDraw::Text { y, .. } => Some(*y),
            _ => None,
        })
    }

    /// `Hud.extractSelectedItemName`: `guiHeight - 59`, then `+ 14` when the
    /// game mode cannot hurt the player. The health, food, air and mount rows
    /// above the hotbar never move it: with armor and a second row of hearts
    /// they reach 69 pixels, and the name stays where vanilla draws it.
    #[test]
    fn the_selected_item_name_sits_fifty_nine_above_the_bottom_edge() {
        let mut highlight = ToolHighlight {
            last: Some(held()),
            timer: 40,
            tip: None,
        };
        let f = font();
        let draws = highlight.draw(320, 240, true, &f, 0);
        assert_eq!(text_top(&draws), Some(240 - 59));
        // Creative and spectator add the fourteen pixels the experience bar
        // and the food row would have taken.
        let draws = highlight.draw(320, 240, false, &f, 0);
        assert_eq!(text_top(&draws), Some(240 - 59 + 14));
        // No timer, no name.
        highlight.timer = 0;
        assert!(highlight.draw(320, 240, true, &f, 0).is_empty());
    }

    /// A part's `highlight_tip` is drawn as it is in place of the styled
    /// name, centred on its own width; without one, a renamed item is italic.
    #[test]
    fn a_highlight_tip_is_drawn_in_place_of_the_name() {
        let f = font();
        let drawn = |highlight: &ToolHighlight| {
            highlight
                .draw(320, 240, true, &f, 0)
                .into_iter()
                .find_map(|d| match d {
                    GuiDraw::Text { text, x, .. } => Some((text, x)),
                    _ => None,
                })
                .unwrap()
        };
        let tip = Text::literal("Charge: 5");
        let mut highlight = ToolHighlight {
            last: Some(held()),
            timer: 40,
            tip: Some(tip.clone()),
        };
        assert_eq!(
            drawn(&highlight),
            (tip.clone(), (320 - width(&f, &tip)) / 2)
        );
        highlight.tip = None;
        let mut renamed = held();
        renamed.custom_name = true;
        highlight.last = Some(renamed.clone());
        assert_eq!(drawn(&highlight).0, renamed.styled());
    }

    /// `Hud.extractOverlayMessage`: the action bar and its text translate to
    /// `guiHeight - 68` and `-4`, again wherever the bars above the hotbar
    /// reach.
    #[test]
    fn the_action_bar_sits_sixty_eight_above_the_bottom_edge() {
        let mut titles = Titles::default();
        titles.set_overlay(Text::literal("Action bar"), false);
        let f = font();
        let draws = titles.overlay_message(320, 240, 0.0, &f, 0);
        let translate = draws.iter().find_map(|d| match d {
            GuiDraw::Push(ops) => ops.iter().find_map(|op| match op {
                PoseOp::Translate(_, y) => Some(*y),
                _ => None,
            }),
            _ => None,
        });
        assert_eq!(translate, Some((240 - 68) as f32));
        // The text is drawn four pixels below that origin, as vanilla's is.
        assert_eq!(text_top(&draws), Some(-4));
    }

    /// Vanilla's title times are Java `int`s, so a sum past `i32::MAX`
    /// wraps instead of panicking: `i32::MAX + 1 + 0` is `i32::MIN`.
    /// Negative parts still keep the current time.
    #[test]
    fn title_times_wrap_like_vanillas_ints() {
        let mut titles = Titles::default();
        titles.set_title(Text::literal("Title"));
        assert_eq!(titles.time, 100);
        titles.set_times(i32::MAX, 1, 0);
        assert_eq!(
            (titles.fade_in, titles.stay, titles.fade_out),
            (i32::MAX, 1, 0)
        );
        assert_eq!(titles.time, i32::MIN);
        titles.set_times(-1, -1, -1);
        assert_eq!(
            (titles.fade_in, titles.stay, titles.fade_out),
            (i32::MAX, 1, 0)
        );
        // Setting the title again recomputes the same wrapped total.
        titles.set_title(Text::literal("Again"));
        assert_eq!(titles.time, i32::MIN);
        // A total that wraps back to positive still draws without panicking:
        // i32::MAX + i32::MAX + 3 wraps to 1.
        titles.set_times(i32::MAX, i32::MAX, 3);
        titles.set_title(Text::literal("Wrapped"));
        assert_eq!(titles.time, 1);
        let f = font();
        let _ = titles.title(320, 240, 0.0, &f, 0);
    }
}

#[cfg(test)]
mod backdrop_tests;
#[cfg(test)]
mod boss_bar_room_tests;

#[cfg(test)]
mod effect_order_tests;

#[cfg(test)]
mod sidebar_entry_tests {
    use super::*;
    use crate::scoreboard::{RenderType, Scoreboard};

    #[test]
    fn sidebar_keeps_only_the_top_fifteen_in_vanillas_order() {
        let mut board = Scoreboard::default();
        board.add_objective(
            "obj",
            "dummy",
            serde_json::json!("Title"),
            RenderType::Integer,
            false,
            None,
        );
        for i in 0..40 {
            board.score_mut(&format!("p{i:02}"), "obj").value = i;
        }
        board.score_mut("#hidden", "obj").value = 1000;
        // Equal values compare owners ignoring case; exact ties keep holder order.
        board.score_mut("B", "obj").value = 39;
        board.score_mut("b", "obj").value = 39;
        let top: Vec<&str> = sidebar_entries(&board, "obj")
            .into_iter()
            .map(|(owner, _)| owner)
            .collect();
        assert_eq!(
            top,
            [
                "B", "b", "p39", "p38", "p37", "p36", "p35", "p34", "p33", "p32", "p31", "p30",
                "p29", "p28", "p27"
            ]
        );
    }
}

#[cfg(test)]
mod sidebar_cache_tests {
    use super::*;
    use crate::hud::Rect;
    use crate::scoreboard::{NumberFormat, RenderType, Scoreboard};
    use std::collections::HashMap;

    /// Missing-glyph metrics, as the other overlay tests use: no game assets.
    fn font() -> Font {
        Font::load(
            &horizon_assets::resource_source::ResourceSource::default(),
            &HashMap::new(),
            &[],
            (1, 1),
            (0, 0),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
        )
    }

    fn board() -> Scoreboard {
        let mut board = Scoreboard::default();
        assert!(board.add_objective(
            "sidebar",
            "dummy",
            serde_json::json!({"text": "Title"}),
            RenderType::Integer,
            false,
            None,
        ));
        for i in 0..3u32 {
            let score = board.score_mut(&format!("Player{i}"), "sidebar");
            score.value = 10 - i as i32;
            score.locked = false;
        }
        board.score_mut("#hidden", "sidebar").value = 99;
        let team = board.add_team("red");
        team.prefix = serde_json::json!({"text": "[R] "});
        team.suffix = serde_json::json!({"text": " x"});
        team.color = Some("red".to_string());
        assert!(board.add_to_team("Player0", "red"));
        board
    }

    const SURFACE: (i32, i32, u32, u32) = (854, 480, 0xC0000000, 0x40000000);

    fn draws(
        cache: &mut SidebarCache,
        board: &Scoreboard,
        font: &Font,
        lang: u64,
    ) -> Arc<[GuiDraw]> {
        let objective = board.objective("sidebar").unwrap();
        cache.draws(
            board, objective, font, SURFACE.0, SURFACE.1, SURFACE.2, SURFACE.3, lang,
        )
    }

    /// What the uncached path produces for the current board: cached output is
    /// compared against this, not just Arc identity.
    fn uncached(board: &Scoreboard, font: &Font) -> Vec<GuiDraw> {
        let objective = board.objective("sidebar").unwrap();
        sidebar_draws(
            SURFACE.0,
            SURFACE.1,
            sidebar_contents(board, objective),
            font,
            SURFACE.2,
            SURFACE.3,
        )
    }

    #[test]
    fn unchanged_board_hits_and_shares_the_same_draws() {
        let board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(&first[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn repeated_team_prefix_bypasses_cache_and_releases_previous_draws() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let previous = Arc::downgrade(&draws(&mut cache, &board, &font, 1));
        assert!(previous.upgrade().is_some());
        for i in 1..15 {
            let name = format!("Player{i}");
            board.score_mut(&name, "sidebar").value = i;
            board.add_to_team(&name, "red");
        }
        board.team_mut("red").unwrap().prefix = serde_json::json!("x".repeat(1500));
        let result = draws(&mut cache, &board, &font, 1);
        assert!(previous.upgrade().is_none());
        assert_eq!(&result[..], &uncached(&board, &font)[..]);
        let weak = Arc::downgrade(&result);
        drop(result);
        assert!(weak.upgrade().is_none());
        board.team_mut("red").unwrap().prefix = serde_json::json!("ok");
        let small = draws(&mut cache, &board, &font, 1);
        assert!(Arc::ptr_eq(&small, &draws(&mut cache, &board, &font, 1)));
    }

    #[test]
    fn compact_input_with_many_styled_spans_is_drawn_but_not_retained() {
        let mut board = board();
        board.objective_mut("sidebar").unwrap().display_name =
            serde_json::json!("§aA§bB".repeat(512));
        let font = font();
        let mut cache = SidebarCache::default();
        let result = draws(&mut cache, &board, &font, 1);
        assert_eq!(&result[..], &uncached(&board, &font)[..]);
        let weak = Arc::downgrade(&result);
        drop(result);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn hidden_holder_changes_still_hit() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        board.score_mut("#hidden", "sidebar").value = 100;
        let second = draws(&mut cache, &board, &font, 1);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn shown_score_change_misses_with_updated_text() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        board.score_mut("Player1", "sidebar").value = 50;
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn number_format_change_misses_with_updated_text() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        board.score_mut("Player1", "sidebar").number_format = Some(NumberFormat::Blank);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn team_affix_change_misses_with_updated_text() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        board.team_mut("red").unwrap().prefix = serde_json::json!({"text": "[X] "});
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn team_membership_change_misses_with_updated_text() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        assert!(board.add_to_team("Player1", "red"));
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn language_generation_change_misses() {
        // Literal text does not depend on the generation, so the content stays
        // equal; the miss itself is what this pins. Translate and keybind
        // components resolve through language and binding state, which is why
        // the generation is in the key at all.
        let board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 2);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(&first[..], &second[..]);
    }

    #[test]
    fn surface_change_misses_with_updated_positions() {
        let board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let objective = board.objective("sidebar").unwrap();
        let first = cache.draws(&board, objective, &font, 854, 480, SURFACE.2, SURFACE.3, 1);
        let second = cache.draws(&board, objective, &font, 800, 480, SURFACE.2, SURFACE.3, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        let expected = sidebar_draws(
            800,
            480,
            sidebar_contents(&board, objective),
            &font,
            SURFACE.2,
            SURFACE.3,
        );
        assert_eq!(&second[..], &expected[..]);
    }

    #[test]
    fn objective_display_change_misses_with_updated_title() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        board.objective_mut("sidebar").unwrap().display_name = serde_json::json!({"text": "New"});
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn sixteenth_row_promotion_misses() {
        // A new holder entering the top 15 changes the rows even though every
        // previously shown row is untouched.
        let mut board = board();
        for i in 3..15u32 {
            board.score_mut(&format!("Player{i}"), "sidebar").value = 10 - i as i32;
        }
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        board.score_mut("Player15", "sidebar").value = 100;
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(&first[..], &second[..]);
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn keybind_components_bypass_the_cache() {
        // A rebind changes the resolved text without touching the board,
        // language or font, so keybind components must never be served cached.
        let mut board = board();
        board.objective_mut("sidebar").unwrap().display_name =
            serde_json::json!({"keybind": "key.jump"});
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn keybind_in_score_display_bypasses() {
        let mut board = board();
        board.score_mut("Player0", "sidebar").display =
            Some(serde_json::json!({"text": "", "extra": [{"keybind": "key.jump"}]}));
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn keybind_in_team_affix_bypasses() {
        let mut board = board();
        board.team_mut("red").unwrap().prefix = serde_json::json!({"keybind": "key.sneak"});
        let font = font();
        let mut cache = SidebarCache::default();
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn inline_objects_bypass_the_cache() {
        let mut board = board();
        let font = font();
        let mut cache = SidebarCache::default();
        // Player profile inline object.
        board.objective_mut("sidebar").unwrap().display_name =
            serde_json::json!({"object": "player", "player": {"name": "Alex"}});
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
        // Atlas sprite inline object (no `object` key, `sprite` present).
        board.objective_mut("sidebar").unwrap().display_name =
            serde_json::json!({"sprite": "minecraft:block/stone"});
        let third = draws(&mut cache, &board, &font, 1);
        let fourth = draws(&mut cache, &board, &font, 1);
        assert!(!Arc::ptr_eq(&third, &fourth));
        assert_eq!(&fourth[..], &uncached(&board, &font)[..]);
    }

    #[test]
    fn cache_resumes_when_live_components_are_removed() {
        let mut board = board();
        board.objective_mut("sidebar").unwrap().display_name =
            serde_json::json!({"keybind": "key.jump"});
        let font = font();
        let mut cache = SidebarCache::default();
        let _ = draws(&mut cache, &board, &font, 1);
        let _ = draws(&mut cache, &board, &font, 1);
        board.objective_mut("sidebar").unwrap().display_name = serde_json::json!({"text": "Title"});
        let first = draws(&mut cache, &board, &font, 1);
        let second = draws(&mut cache, &board, &font, 1);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(&second[..], &uncached(&board, &font)[..]);
    }
}
