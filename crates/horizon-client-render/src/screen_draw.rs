//! Menu screens as the `GuiGraphicsExtractor` calls vanilla's widgets make
//! (sprites, texture blits, fills, text highlight, text, scissor and the
//! tooltip), with ports of the widgets that make them: `StringWidget`,
//! `MultiLineTextWidget`, `Button`, `EditBox` (a font-aware port, scrolling
//! included) and the label layouts. The screen layouts built on them
//! (`pack_screen`) are compared with vanilla's calls by the parity harnesses;
//! [`paint`] draws them with the HUD batch.
use crate::{
    font::Font,
    hud::{HudAtlas, HudBatch},
    text::{Style, Text, legacy_format},
};

/// The screen-owned boundaries between its background, contents and overlays.
///
/// Renderers report these while drawing, so the game can dispatch render hooks
/// with its real client host without lower client systems depending on gameplay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPhase {
    Background,
    Foreground,
}

/// One GUI call.
#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// `blitSprite`, the id without its namespace.
    Sprite {
        sprite: String,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: i32,
    },
    /// `blit` of a texture region; `texture` is the full path (`textures/…png`).
    Blit {
        texture: String,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        u: f32,
        v: f32,
        src: [i32; 2],
        tex: [i32; 2],
        color: i32,
    },
    /// `fill`, corners sorted.
    Fill {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: i32,
    },
    /// `textHighlight`.
    Highlight {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
    },
    Text {
        text: Text,
        x: i32,
        y: i32,
        color: i32,
        shadow: bool,
    },
    /// `enableScissor`, `disableScissor`.
    Scissor {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
    },
    NoScissor,
    /// `setTooltipForNextFrame`: the split lines and the mouse.
    Tooltip {
        lines: Vec<Text>,
        x: i32,
        y: i32,
    },
}

pub const WHITE: i32 = -1;
pub const GRAY: u32 = 0xAAAAAA;
pub const DARK_GRAY: u32 = 0x555555;

pub fn fill(out: &mut Vec<Draw>, x0: i32, y0: i32, x1: i32, y1: i32, color: i32) {
    out.push(Draw::Fill {
        x0: x0.min(x1),
        y0: y0.min(y1),
        x1: x0.max(x1),
        y1: y0.max(y1),
        color,
    });
}
/// What a screen wants drawn behind it, for screens that are Horizon's own.
///
/// The panorama is the spinning cube the renderer draws before the HUD, not
/// something a draw list can hold, so a screen cannot simply emit it: it says
/// here that it wants one and the renderer obeys. Existing screens that
/// already show a panorama (the title and the loading screens) decide it
/// their own way, in `Game::shows_panorama`, and are untouched by this: a
/// screen that leaves this at [`Backdrop::None`] behaves exactly as before.
///
/// This exists so a new Horizon screen can have the menu panorama without
/// each one growing its own special case in the frame loop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    /// Whatever is already behind the screen: the world, or the flat menu
    /// background the screen draws itself. The default, and what every
    /// vanilla screen uses.
    #[default]
    None,
    /// The menu panorama, as the title screen shows it. The screen should
    /// still draw its own panels over it; the panorama only replaces what
    /// would otherwise be empty background.
    Panorama,
}

pub fn sprite(out: &mut Vec<Draw>, sprite: &str, x: i32, y: i32, w: i32, h: i32) {
    out.push(Draw::Sprite {
        sprite: sprite.to_owned(),
        x,
        y,
        w,
        h,
        color: WHITE,
    });
}
/// `blit(pipeline, texture, x, y, u, v, w, h, texW, texH)`.
pub fn blit(
    out: &mut Vec<Draw>,
    texture: &str,
    x: i32,
    y: i32,
    uv: (f32, f32),
    w: i32,
    h: i32,
    tex: [i32; 2],
) {
    out.push(Draw::Blit {
        texture: texture.to_owned(),
        x,
        y,
        w,
        h,
        u: uv.0,
        v: uv.1,
        src: [w, h],
        tex,
        color: WHITE,
    });
}
/// `graphics.text`: dropped when fully transparent; legacy codes resolved.
pub fn text(out: &mut Vec<Draw>, text: Text, x: i32, y: i32, color: i32, shadow: bool) {
    if (color as u32) >> 24 != 0 {
        out.push(Draw::Text {
            text: text.resolve_legacy(),
            x,
            y,
            color,
            shadow,
        });
    }
}
/// `graphics.text` on text the caller already styled, drawn as it is: a `§`
/// in it stays a character, as `FormattedCharSequence.forward`
/// (`StringDecomposer.iterate`, not `iterateFormatted`) draws it. An edit box
/// builds its own sequence that way, so a `§` in its value shows.
pub fn text_as_typed(out: &mut Vec<Draw>, text: Text, x: i32, y: i32, color: i32, shadow: bool) {
    if (color as u32) >> 24 != 0 {
        out.push(Draw::Text {
            text,
            x,
            y,
            color,
            shadow,
        });
    }
}

/// `StringDecomposer.iterateFormatted`: the drawn characters of `contents`,
/// with their index in it and their style; legacy `§` codes restyle what
/// follows them, `§r` returns to `reset`.
pub fn formatted(contents: &str, current: &Style, reset: &Style) -> Vec<(usize, char, Style)> {
    let chars: Vec<char> = contents.chars().collect();
    let mut style = current.clone();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '§' {
            let Some(code) = chars.get(i + 1) else { break };
            let code = code.to_ascii_lowercase();
            if let Some(c) = crate::text::COLORS.iter().find(|c| c.0 == code) {
                style = Style {
                    color: Some(c.2),
                    bold: Some(false),
                    italic: Some(false),
                    underlined: Some(false),
                    strikethrough: Some(false),
                    obfuscated: Some(false),
                    ..style
                };
            } else {
                match code {
                    'k' => style.obfuscated = Some(true),
                    'l' => style.bold = Some(true),
                    'm' => style.strikethrough = Some(true),
                    'n' => style.underlined = Some(true),
                    'o' => style.italic = Some(true),
                    'r' => style = reset.clone(),
                    _ => {}
                }
            }
            i += 2;
            continue;
        }
        out.push((i, c, style.clone()));
        i += 1;
    }
    out
}

/// Text measurement as vanilla's `Font` and `StringSplitter` do it, on
/// text whose spans may hold legacy `§` codes (each span is a component's
/// contents and style).
pub struct Measure<'a>(pub &'a Font);
impl Measure<'_> {
    /// `Font.width`.
    pub fn width(&self, t: &Text) -> i32 {
        self.0.width_text(&t.resolve_legacy()) as i32
    }
    /// `Font.width(FormattedCharSequence)` of a sequence drawn as it is: a
    /// `§` in the text counts as the glyph it is drawn as.
    pub fn width_drawn(&self, t: &Text) -> i32 {
        self.0.width_drawn(t) as i32
    }
    pub fn width_str(&self, s: &str) -> i32 {
        self.0.width(s) as i32
    }
    /// `StringSplitter.headByWidth`: the leading characters whose widths sum to at most `max`.
    pub fn head(&self, t: &Text, max: i32) -> Text {
        let mut left = max as f32;
        let mut out = Text::empty();
        for span in &t.spans {
            let mut end = None;
            let mut position = 0;
            for (i, c, style) in formatted(&span.text, &span.style, &span.style) {
                left -= self.0.advance(c, &style);
                if left >= 0.0 {
                    position = i + 1;
                } else {
                    end = Some(position);
                    break;
                }
            }
            match end {
                Some(p) => {
                    out.push(Text::styled(
                        span.text.chars().take(p).collect::<String>(),
                        span.style.clone(),
                    ));
                    return out;
                }
                None => out.push(Text::styled(span.text.clone(), span.style.clone())),
            }
        }
        t.clone()
    }
    /// `Font.plainSubstrByWidth`, from the start or (`tail`) the end, in characters.
    pub fn plain(&self, s: &str, max: i32, tail: bool) -> usize {
        if tail {
            self.0.fit_reverse(s, max as f32)
        } else {
            self.0.fit(s, max as f32)
        }
    }
    /// `StringSplitter.splitLines` (`Font.split`): breaks at a newline, or
    /// at the last space (else the character) once the width is exceeded;
    /// the rest of a broken part takes the style found at the break, legacy
    /// codes counted from the root style.
    pub fn split(&self, t: &Text, max: i32) -> Vec<Text> {
        let mut lines = Vec::new();
        self.for_each_line(t, max, |line| {
            lines.push(line);
            true
        });
        lines
    }
    /// Feed split lines to `emit` until it returns false. The line splitter
    /// keeps a cursor into the spans instead of rebuilding the formatted
    /// characters and flat part list for every line, so splitting is linear
    /// in the length of `t`.
    fn for_each_line(&self, t: &Text, max: i32, mut emit: impl FnMut(Text) -> bool) {
        let mut splitter = LineSplitter::new(self.0, t, max);
        while let Some(line) = splitter.next_line() {
            if !emit(line) {
                break;
            }
        }
    }
    /// `split(t, max).len().min(max_rows)` without building the lines.
    pub(crate) fn line_count(&self, t: &Text, max: i32, max_rows: usize) -> usize {
        if max_rows == 0 {
            return 0;
        }
        let mut splitter = LineSplitter::new(self.0, t, max);
        let mut count = 0;
        while count < max_rows && splitter.count_next_line() {
            count += 1;
        }
        count
    }
}

/// A span slice of a line splitter: the remaining text of one input span
/// with the style it currently carries (a split can restyle its remainder).
struct SplitPart<'a> {
    text: &'a str,
    style: Style,
}

/// Linear `Measure::split`: a cursor over [`SplitPart`]s plus the current
/// scan, preserving the legacy `StringDecomposer`/`FlatComponents` result
/// exactly (including restyled remainders and skipped newline/space).
struct LineSplitter<'a, 't> {
    font: &'a Font,
    max: f32,
    parts: Vec<SplitPart<'t>>,
    head: usize,
    start_byte: usize,
    force_new_line: bool,
}

impl<'a, 't> LineSplitter<'a, 't> {
    fn new(font: &'a Font, t: &'t Text, max: i32) -> Self {
        let parts = t
            .spans
            .iter()
            .filter(|span| !span.text.is_empty())
            .map(|span| SplitPart {
                text: span.text.as_str(),
                style: span.style.clone(),
            })
            .collect();
        Self {
            font,
            max: (max as f32).max(1.0),
            parts,
            head: 0,
            start_byte: 0,
            force_new_line: false,
        }
    }

    fn advance_head(&mut self) {
        self.head += 1;
        self.start_byte = 0;
    }

    fn next_line(&mut self) -> Option<Text> {
        if self.head >= self.parts.len() {
            return self.emit_remaining();
        }
        match self.next_break() {
            Some((at, split_style, skip, new_line)) => {
                self.force_new_line = new_line;
                let mut line = Text::empty();
                self.consume_line(at, split_style, skip, Some(&mut line));
                Some(line)
            }
            None => self.emit_remaining(),
        }
    }

    /// Advance past the next line without building its text; true when a
    /// line was consumed.
    fn count_next_line(&mut self) -> bool {
        if self.head >= self.parts.len() {
            if self.force_new_line {
                self.force_new_line = false;
                return true;
            }
            return false;
        }
        match self.next_break() {
            Some((at, split_style, skip, new_line)) => {
                self.force_new_line = new_line;
                self.consume_line(at, split_style, skip, None);
                true
            }
            None => {
                self.consume_remaining();
                true
            }
        }
    }

    /// Find the next break: `(raw char offset, style at the break, skip the
    /// break character, the break was a newline)`.
    fn next_break(&mut self) -> Option<(usize, Style, bool, bool)> {
        let reset = Style::default();
        let (mut width, mut had_visible, mut offset) = (0.0f32, false, 0usize);
        let mut last_space: Option<(usize, Style)> = None;
        for pi in self.head..self.parts.len() {
            let part = &self.parts[pi];
            let start_byte = if pi == self.head { self.start_byte } else { 0 };
            let mut style = part.style.clone();
            let mut raw = 0usize;
            let mut chars = part.text[start_byte..].chars();
            while let Some(c) = chars.next() {
                if c == '§' {
                    raw += 1;
                    let Some(code) = chars.next() else { break };
                    raw += 1;
                    style = legacy_format(&style, code, &reset);
                    continue;
                }
                let at = offset + raw;
                raw += 1;
                if c == '\n' {
                    return Some((at, style, true, true));
                }
                if c == ' ' {
                    last_space = Some((at, style.clone()));
                }
                let step = self.font.advance(c, &style);
                width += step;
                if had_visible && width > self.max {
                    let (at, split_style, skip) = match last_space {
                        Some((at, style)) => (at, style, true),
                        None => (at, style, false),
                    };
                    return Some((at, split_style, skip, false));
                }
                had_visible |= step != 0.0;
            }
            offset += raw;
        }
        None
    }

    /// Split at the raw character index `at` of the current cursor: consume
    /// the prefix (into `line` when given), skip the break character when
    /// `skip` is set, and restyle the remainder at the break as
    /// `FlatComponents.splitAt` does.
    fn consume_line(
        &mut self,
        at: usize,
        split_style: Style,
        skip: bool,
        mut line: Option<&mut Text>,
    ) {
        let mut remaining = at;
        let mut inside = at == 0;
        while remaining > 0 {
            let part = &self.parts[self.head];
            let suffix = &part.text[self.start_byte..];
            let (end, chars, complete) = bounded_prefix(suffix, remaining);
            if let Some(line) = line.as_deref_mut() {
                let slice = &suffix[..end];
                if !slice.is_empty() {
                    line.push(styled_run(slice, &part.style));
                }
            }
            if complete {
                remaining -= chars;
                self.advance_head();
                inside = false;
            } else {
                self.start_byte += end;
                remaining = 0;
                inside = true;
            }
        }
        let head_before = self.head;
        if skip && self.head < self.parts.len() {
            let part = &self.parts[self.head];
            let ch = part.text[self.start_byte..]
                .chars()
                .next()
                .expect("a break points at a character");
            self.start_byte += ch.len_utf8();
            if self.start_byte >= part.text.len() {
                self.advance_head();
            }
        }
        if (skip || inside) && self.head == head_before && self.head < self.parts.len() {
            self.parts[self.head].style = split_style;
        }
    }

    fn consume_remaining(&mut self) {
        self.head = self.parts.len();
        self.start_byte = 0;
        self.force_new_line = false;
    }

    fn emit_remaining(&mut self) -> Option<Text> {
        if self.head >= self.parts.len() {
            if self.force_new_line {
                self.force_new_line = false;
                return Some(Text::empty());
            }
            return None;
        }
        let mut line = Text::empty();
        for pi in self.head..self.parts.len() {
            let part = &self.parts[pi];
            let slice = if pi == self.head {
                &part.text[self.start_byte..]
            } else {
                part.text
            };
            if !slice.is_empty() {
                line.push(styled_run(slice, &part.style));
            }
        }
        self.consume_remaining();
        Some(line)
    }
}

/// Byte index of the `chars`-th character of `s` (or its length).
/// The first at most `max` characters of `s`: their byte length, how many
/// characters they are, and whether that reached the end of `s`. It walks only
/// the prefix it returns (plus one character to tell whether more remain).
fn bounded_prefix(s: &str, max: usize) -> (usize, usize, bool) {
    let mut count = 0;
    for (byte, _) in s.char_indices() {
        if count == max {
            return (byte, count, false);
        }
        count += 1;
    }
    (s.len(), count, true)
}

/// One output span of a split line, with the style and local origin
/// `Text::styled` produced before the splitter became cursor-based.
fn styled_run(s: &str, style: &Style) -> Text {
    if *style == Style::default() {
        Text::literal(s.to_owned())
    } else {
        Text::literal(s.to_owned()).map_styles(|own| own.clone_from(style))
    }
}

/// `TextAlignment.CENTER.calculateLeft`.
pub fn center_left(anchor: i32, width: i32) -> i32 {
    anchor - width / 2
}

/// `ComponentRenderUtils.clipText`: as much as fits before an unstyled "...".
pub fn clip(m: &Measure, t: &Text, width: i32) -> Text {
    m.head(t, width - m.width_str("..."))
        .append(Text::literal("..."))
}

/// `StringWidget` (CLAMPED) at its position: its single line, clipped when wider than `max_width`.
pub fn string_widget(
    out: &mut Vec<Draw>,
    m: &Measure,
    message: &Text,
    x: i32,
    y: i32,
    max_width: i32,
) {
    let w = m.width(message);
    let max = if max_width > 0 { max_width } else { w };
    let line = if w > max {
        clip(m, message, max)
    } else {
        message.clone()
    };
    text(out, line, x, y, WHITE, true);
}

/// `MultiLineLabel.create(font, maxWidth, maxRows, message)`: the lines and their widths;
/// the last kept line gets "..." in `ellipsis` (the message's own style) when rows were cut.
pub fn label_lines(
    m: &Measure,
    message: &Text,
    max_width: i32,
    max_rows: usize,
    ellipsis: &Style,
) -> Vec<(Text, i32)> {
    if max_rows == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut more = false;
    m.for_each_line(message, max_width, |line| {
        if lines.len() == max_rows {
            more = true;
            return false;
        }
        lines.push(line);
        true
    });
    if more {
        let last = lines.pop().expect("max_rows > 0 and another line followed");
        let clipped = m.head(&last, m.width(&last) - m.width_str("..."));
        lines.push(clipped.append(Text::styled("...", ellipsis.clone())));
    }
    lines
        .into_iter()
        .map(|line| {
            let w = m.width(&line);
            (line, w)
        })
        .collect()
}
/// `MultiLineTextWidget.getWidth`.
pub fn label_width(lines: &[(Text, i32)], max_width: i32) -> i32 {
    lines.iter().map(|l| l.1).max().unwrap_or(0).min(max_width)
}
/// `MultiLineTextWidget.visitLines`.
pub fn label(
    out: &mut Vec<Draw>,
    lines: &[(Text, i32)],
    x: i32,
    y: i32,
    max_width: i32,
    centered: bool,
) {
    let mid = x + label_width(lines, max_width) / 2;
    for (i, (line, w)) in lines.iter().enumerate() {
        let left = if centered { center_left(mid, *w) } else { x };
        text(out, line.clone(), left, y + 9 * i as i32, WHITE, true);
    }
}

/// `ActiveTextCollector.PERIOD_PER_SCROLLED_PIXEL`.
const PERIOD_PER_SCROLLED_PIXEL: f64 = 0.5;
/// `ActiveTextCollector.MIN_SCROLL_PERIOD`.
const MIN_SCROLL_PERIOD: f64 = 3.0;

/// How far `ActiveTextCollector.defaultScrollingHelper` has slid a line left
/// of the box's left edge at `now_ms` (`Util.getMillis`), for a line that
/// overflows the box by `max_position` pixels. A whole cycle takes
/// `max(max_position * 0.5, 3)` seconds, eased with a sine, so the line rests
/// a moment at each end; at time 0 it is at the far end.
pub fn scroll_offset(max_position: i32, now_ms: i64) -> i32 {
    let time = now_ms as f64 / 1000.0;
    let period = (f64::from(max_position) * PERIOD_PER_SCROLLED_PIXEL).max(MIN_SCROLL_PERIOD);
    let alpha = horizon_core::jmath::sin(
        (std::f64::consts::PI / 2.0)
            * horizon_core::jmath::cos(std::f64::consts::PI * 2.0 * time / period),
    ) / 2.0
        + 0.5;
    // `Mth.lerp(alpha, 0.0, maxPosition)`, then the `(int)` cast.
    (0.0 + alpha * (f64::from(max_position) - 0.0)) as i32
}

/// `ActiveTextCollector.defaultScrollingHelper` with the line height of 9
/// that `acceptScrolling` passes: a message that fits is centred on
/// `center_x`, kept inside `[left, right]`; a wider one is left-aligned,
/// clipped to the box and slides back and forth with the clock (`now_ms`).
/// Vanilla intersects that clip with the enclosing scissor; `paint` does not
/// stack scissors, so this must not be drawn inside another `Draw::Scissor`.
pub fn scrolling_text(
    out: &mut Vec<Draw>,
    m: &Measure,
    message: &Text,
    center_x: i32,
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
    now_ms: i64,
) {
    let line_width = m.width(message);
    let text_top = (top + bottom - 9) / 2 + 1;
    let available = right - left;
    if line_width > available {
        let pos = scroll_offset(line_width - available, now_ms);
        out.push(Draw::Scissor {
            x0: left,
            y0: top,
            x1: right,
            y1: bottom,
        });
        text(out, message.clone(), left - pos, text_top, WHITE, true);
        out.push(Draw::NoScissor);
    } else {
        // Here `left + line_width / 2 <= right - line_width / 2`, so the
        // clamp's bounds are in order.
        let text_x = center_x.clamp(left + line_width / 2, right - line_width / 2);
        let at = center_left(text_x, line_width);
        text(out, message.clone(), at, text_top, WHITE, true);
    }
}

/// `ActiveTextCollector.acceptScrollingWithDefaultCenter`: `scrolling_text`
/// centred between `left` and `right`.
pub fn scrolling_with_default_center(
    out: &mut Vec<Draw>,
    m: &Measure,
    message: &Text,
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
    now_ms: i64,
) {
    let center = (left + right) / 2;
    scrolling_text(out, m, message, center, left, right, top, bottom, now_ms);
}

/// `AbstractWidget.extractScrollingStringOverContents`: `message` over the
/// widget's box less `margin` on each side (centred, or scrolling when too
/// wide).
pub fn scrolling_string_over_contents(
    out: &mut Vec<Draw>,
    m: &Measure,
    message: &Text,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    margin: i32,
    now_ms: i64,
) {
    let (left, right) = (x + margin, x + w - margin);
    scrolling_with_default_center(out, m, message, left, right, y, y + h, now_ms);
}

/// `Button` (`extractDefaultSprite`, then `AbstractButton.extractDefaultLabel`:
/// `extractScrollingStringOverContents` with a margin of 2, which scrolls a
/// label wider than the button with the clock, `now_ms`).
pub fn button(
    out: &mut Vec<Draw>,
    m: &Measure,
    label: &Text,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    active: bool,
    highlighted: bool,
    now_ms: i64,
) {
    // Its narration: hovered is the mouse over it (`isHovered`), which the
    // narrator tests.
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(
            label.plain(),
            [x as f32, y as f32, w as f32, h as f32],
            active,
        )
    });
    let sprite_id = if !active {
        "widget/button_disabled"
    } else if highlighted {
        "widget/button_highlighted"
    } else {
        "widget/button"
    };
    sprite(out, sprite_id, x, y, w, h);
    // `AbstractWidget.WithInactiveMessage.defaultInactiveMessage`: an inactive
    // widget's message is -6250336 (0xFFA0A0A0), not the active white.
    let inactive;
    let label = if active {
        label
    } else {
        inactive = label.clone().with_color(0xFFA0_A0A0);
        &inactive
    };
    scrolling_string_over_contents(out, m, label, x, y, w, h, 2, now_ms);
}
/// `Tooltip.splitTooltip` of a widget's tooltip, shown under the mouse.
pub fn tooltip(out: &mut Vec<Draw>, m: &Measure, message: &Text, mouse: (i32, i32)) {
    out.push(Draw::Tooltip {
        lines: m.split(message, 170),
        x: mouse.0,
        y: mouse.1,
    });
}
/// `AbstractWidget.areCoordinatesInRectangle`.
pub fn inside(mouse: (i32, i32), x: i32, y: i32, w: i32, h: i32) -> bool {
    mouse.0 >= x && mouse.1 >= y && mouse.0 < x + w && mouse.1 < y + h
}

/// Vanilla's `EditBox`: value, cursor, selection and the first shown
/// character, which follows the cursor as `scrollTo` moves it. Positions
/// are in characters.
#[derive(Clone, Debug)]
pub struct TextField {
    pub value: String,
    pub cursor: usize,
    pub highlight: usize,
    pub display: usize,
    pub max_length: usize,
    pub bordered: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub focused: bool,
    /// `EditBox.isEditable`: a read-only field asks for the forbidden sign
    /// under the pointer instead of the I-beam.
    pub editable: bool,
    pub text_color: i32,
    pub text_shadow: bool,
    pub hint: Option<Text>,
    pub suggestion: Option<String>,
    /// `getMessage`: what the narrator calls the box.
    pub message: String,
}
fn chars(s: &str) -> usize {
    s.chars().count()
}
fn sub(s: &str, from: usize, to: usize) -> String {
    s.chars().skip(from).take(to.saturating_sub(from)).collect()
}
/// A text field with the font that scrolls it.
struct MeasuredField<'a, 'm>(&'a mut TextField, &'a Measure<'m>);
impl crate::clipboard::Editable for MeasuredField<'_, '_> {
    fn select_all(&mut self) {
        let len = chars(&self.0.value);
        self.0.move_cursor_to(self.1, len, false);
        self.0.set_highlight(self.1, 0);
    }
    fn selected_text(&self) -> String {
        self.0.selected_text()
    }
    fn insert(&mut self, text: &str) -> bool {
        let before = self.0.value.clone();
        self.0.insert_text(self.1, text);
        self.0.value != before
    }
}
impl TextField {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            value: String::new(),
            cursor: 0,
            highlight: 0,
            display: 0,
            max_length: 32,
            bordered: true,
            x,
            y,
            width,
            height,
            focused: false,
            editable: true,
            text_color: -2039584,
            text_shadow: true,
            hint: None,
            suggestion: None,
            message: String::new(),
        }
    }
    pub fn inner_width(&self) -> i32 {
        if self.bordered {
            self.width - 8
        } else {
            self.width
        }
    }
    fn text_x(&self) -> i32 {
        self.x + if self.bordered { 4 } else { 0 }
    }
    fn text_y(&self) -> i32 {
        if self.bordered {
            self.y + (self.height - 8) / 2
        } else {
            self.y
        }
    }
    /// `setValue`.
    pub fn set_value(&mut self, m: &Measure, value: &str) {
        self.value = crate::ui::utf16_prefix(value, self.max_length);
        self.move_cursor_to(m, chars(&self.value), false);
        self.set_highlight(m, self.cursor);
    }
    /// `insertText`: replaces the selection within the maximum length. True
    /// when the value changed (its responder runs). The limit is in UTF-16
    /// code units, as Java's `String.length()` counts them.
    pub fn insert_text(&mut self, m: &Measure, input: &str) -> bool {
        let (start, end) = (
            self.cursor.min(self.highlight),
            self.cursor.max(self.highlight),
        );
        let selected_units: usize = self
            .value
            .chars()
            .skip(start)
            .take(end - start)
            .map(char::len_utf16)
            .sum();
        let room = self
            .max_length
            .saturating_sub(crate::ui::utf16_len(&self.value) - selected_units);
        if room == 0 {
            return false;
        }
        let filtered: String = input
            .chars()
            .filter(|c| *c >= ' ' && *c != '\u{7f}' && *c != '§')
            .collect();
        let insert = crate::ui::utf16_prefix(&filtered, room);
        let n = chars(&insert);
        self.value = format!(
            "{}{}{}",
            sub(&self.value, 0, start),
            insert,
            sub(&self.value, end, chars(&self.value))
        );
        self.set_cursor(m, start + n);
        self.set_highlight(m, self.cursor);
        true
    }
    /// `deleteChars(dir)`: the selection, or `dir` characters from the cursor.
    pub fn delete_chars(&mut self, m: &Measure, dir: isize) -> bool {
        if self.value.is_empty() {
            return false;
        }
        if self.highlight != self.cursor {
            return self.insert_text(m, "");
        }
        let pos = (self.cursor as isize + dir).clamp(0, chars(&self.value) as isize) as usize;
        let (start, end) = (pos.min(self.cursor), pos.max(self.cursor));
        if start == end {
            return false;
        }
        self.value = format!(
            "{}{}",
            sub(&self.value, 0, start),
            sub(&self.value, end, chars(&self.value))
        );
        self.set_cursor(m, start);
        self.move_cursor_to(m, start, false);
        true
    }
    pub fn move_cursor_to(&mut self, m: &Measure, pos: usize, extend: bool) {
        self.set_cursor(m, pos);
        if !extend {
            self.set_highlight(m, self.cursor);
        }
    }
    fn set_cursor(&mut self, m: &Measure, pos: usize) {
        self.cursor = pos.min(chars(&self.value));
        self.scroll_to(m, self.cursor);
    }
    fn set_highlight(&mut self, m: &Measure, pos: usize) {
        self.highlight = pos.min(chars(&self.value));
        self.scroll_to(m, self.highlight);
    }
    fn scroll_to(&mut self, m: &Measure, pos: usize) {
        let len = chars(&self.value);
        self.display = self.display.min(len);
        let inner = self.inner_width();
        let rest = sub(&self.value, self.display, len);
        let last = m.plain(&rest, inner, false) + self.display;
        let mut display = self.display as isize;
        if pos == self.display {
            display -= m.plain(&self.value, inner, true) as isize;
        }
        if pos > last {
            display += (pos - last) as isize;
        } else if pos as isize <= display {
            display = pos as isize;
        }
        self.display = display.clamp(0, len as isize) as usize;
    }
    /// `getWordPosition(dir, from)`: past the next space run, or back to the
    /// start of the word.
    pub fn word_position(&self, dir: isize, from: usize) -> usize {
        crate::ui::word_position(&self.value, dir, from)
    }
    /// `keyPressed` of a focused, editable box: `Some(changed)` when handled.
    pub fn key(
        &mut self,
        m: &Measure,
        key: winit::keyboard::KeyCode,
        shift: bool,
        ctrl: bool,
    ) -> Option<bool> {
        use winit::keyboard::KeyCode as K;
        let len = chars(&self.value);
        match key {
            K::Backspace | K::Delete => {
                let dir = if key == K::Backspace { -1 } else { 1 };
                if !ctrl {
                    return Some(self.delete_chars(m, dir));
                }
                // deleteWords.
                if self.value.is_empty() {
                    return Some(false);
                }
                if self.highlight != self.cursor {
                    return Some(self.insert_text(m, ""));
                }
                let to = self.word_position(dir, self.cursor);
                return Some(self.delete_chars(m, to as isize - self.cursor as isize));
            }
            K::Home => self.move_cursor_to(m, 0, shift),
            K::End => self.move_cursor_to(m, len, shift),
            K::ArrowRight | K::ArrowLeft => {
                let dir = if key == K::ArrowRight { 1 } else { -1 };
                let to = if ctrl {
                    self.word_position(dir, self.cursor)
                } else {
                    (self.cursor as isize + dir).clamp(0, len as isize) as usize
                };
                self.move_cursor_to(m, to, shift);
            }
            K::KeyA if ctrl && !shift => {
                self.move_cursor_to(m, len, false);
                self.set_highlight(m, 0);
            }
            _ => return None,
        }
        Some(false)
    }
    /// `key`, else the `text` the key types (`charTyped`): `Some(changed)` when the box used it.
    /// Select all is `shortcut`'s, by the layout's letter: here A may come with AltGr's Ctrl.
    pub(crate) fn key_or_text(
        &mut self,
        m: &Measure,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
        ctrl: bool,
    ) -> Option<bool> {
        if key != winit::keyboard::KeyCode::KeyA
            && let Some(changed) = self.key(m, key, shift, ctrl)
        {
            return Some(changed);
        }
        let typed: String = text?.chars().filter(|c| !c.is_control()).collect();
        (!typed.is_empty()).then(|| self.insert_text(m, &typed))
    }
    /// Ctrl+A/C/V/X (`EditBox.keyPressed`). True when the value changed.
    pub fn shortcut(
        &mut self,
        m: &Measure,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        crate::clipboard::apply(&mut MeasuredField(self, m), shortcut, clipboard)
    }
    /// `getHighlighted`.
    pub fn selected_text(&self) -> String {
        sub(
            &self.value,
            self.cursor.min(self.highlight),
            self.cursor.max(self.highlight),
        )
    }
    /// `getScreenX`: where a character index is drawn, from the box's left.
    pub fn screen_x(&self, m: &Measure, index: usize) -> i32 {
        if index > chars(&self.value) {
            return self.x;
        }
        self.x + m.width_str(&sub(&self.value, 0, index))
    }
    /// `setCursorPosition` then `setHighlightPos`.
    pub fn set_cursor_and_highlight(&mut self, m: &Measure, pos: usize) {
        self.set_cursor(m, pos);
        self.set_highlight(m, pos);
    }
    /// `findClickedPositionInText`: the character boundary under `x`.
    fn clicked_position(&self, m: &Measure, x: f64) -> usize {
        let pos = (x.floor() as i32 - self.text_x()).clamp(0, self.inner_width());
        let rest = sub(&self.value, self.display, chars(&self.value));
        self.display + m.plain(&rest, pos, false)
    }
    /// `onClick`: the cursor where the mouse is (`findClickedPositionInText`).
    /// `EditBox.onClick` / `MultiLineEditBox.onClick`: a double click selects
    /// the word the pointer is in (`EditBox.selectWord`), any other click
    /// places the caret there.
    pub fn click(&mut self, m: &Measure, x: f64, extend: bool, double: bool) {
        let at = self.clicked_position(m, x);
        if double {
            let start = crate::ui::word_position(&self.value, -1, at);
            let end = crate::ui::word_position(&self.value, 1, at);
            self.move_cursor_to(m, start, false);
            self.move_cursor_to(m, end, true);
        } else {
            self.move_cursor_to(m, at, extend);
        }
    }
    /// `EditBox.onDrag`: the selection follows the pointer.
    pub fn drag_to(&mut self, m: &Measure, x: f64) {
        let at = self.clicked_position(m, x);
        self.move_cursor_to(m, at, true);
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64
            && y >= self.y as f64
            && x < (self.x + self.width) as f64
            && y < (self.y + self.height) as f64
    }
    /// `extractWidgetRenderState`; `blink_ms` is the time since the field
    /// was focused, `format` styles a substring starting at a character index.
    pub fn draw(
        &self,
        out: &mut Vec<Draw>,
        m: &Measure,
        blink_ms: u64,
        format: Option<&dyn Fn(&str, usize) -> Text>,
    ) {
        self.draw_hovered(out, m, blink_ms, format, false);
    }
    /// [`Self::draw`] with the pointer's hover over the field: a hovered box
    /// asks for the I-beam, or the forbidden sign when it takes no input
    /// (`EditBox.handleCursor`), and is highlighted (`isHighlighted`); not
    /// hovered asks for nothing.
    pub fn draw_hovered(
        &self,
        out: &mut Vec<Draw>,
        m: &Measure,
        blink_ms: u64,
        format: Option<&dyn Fn(&str, usize) -> Text>,
        hovered: bool,
    ) {
        crate::widgets::text_cursor(hovered, self.editable);
        let rect = [
            self.x as f32,
            self.y as f32,
            self.width as f32,
            self.height as f32,
        ];
        crate::widgets::target_as(rect, crate::widgets::Kind::Field);
        crate::widgets::narratable(|| {
            let value = match format {
                Some(f) => f(&self.value, 0).plain(),
                None => self.value.clone(),
            };
            crate::widgets::Narratable::edit_box(self.message.clone(), value, rect)
                .focused(self.focused)
        });
        if self.bordered {
            let s = if self.focused || hovered {
                "widget/text_field_highlighted"
            } else {
                "widget/text_field"
            };
            sprite(out, s, self.x, self.y, self.width, self.height);
        }
        let color = self.text_color;
        let len = chars(&self.value);
        let rest = sub(&self.value, self.display, len);
        let shown_len = m.plain(&rest, self.inner_width(), false);
        let displayed = sub(&rest, 0, shown_len);
        let rel_cursor = self.cursor as isize - self.display as isize;
        let on_screen = rel_cursor >= 0 && rel_cursor <= shown_len as isize;
        let show_cursor = self.focused && (blink_ms / 300).is_multiple_of(2) && on_screen;
        let (tx, ty) = (self.text_x(), self.text_y());
        let mut draw_x = tx;
        let rel_highlight =
            (self.highlight as isize - self.display as isize).clamp(0, shown_len as isize) as usize;
        let styled = |s: String, offset: usize| match format {
            Some(f) => f(&s, offset),
            None => Text::literal(s),
        };
        if !displayed.is_empty() {
            let half = if on_screen {
                sub(&displayed, 0, rel_cursor as usize)
            } else {
                displayed.clone()
            };
            let t = styled(half, self.display);
            let w = m.width_drawn(&t);
            text_as_typed(out, t, draw_x, ty, color, self.text_shadow);
            draw_x += w + 1;
        }
        // `value.length() >= maxLength` is Java's length: UTF-16 units.
        let insert = self.cursor < len || crate::ui::utf16_len(&self.value) >= self.max_length;
        let mut cursor_x = draw_x;
        if !on_screen {
            cursor_x = if rel_cursor > 0 { tx + self.width } else { tx };
        } else if insert {
            cursor_x -= 1;
            draw_x -= 1;
        }
        if !displayed.is_empty() && on_screen && (rel_cursor as usize) < shown_len {
            let t = styled(sub(&displayed, rel_cursor as usize, shown_len), self.cursor);
            text_as_typed(out, t, draw_x, ty, color, self.text_shadow);
        }
        if let Some(hint) = &self.hint
            && displayed.is_empty()
            && !self.focused
        {
            text(out, hint.clone(), draw_x, ty, color, true);
        }
        if !insert && let Some(s) = &self.suggestion {
            text(
                out,
                Text::literal(s.clone()),
                cursor_x - 1,
                ty,
                -8355712,
                self.text_shadow,
            );
        }
        if rel_highlight as isize != rel_cursor {
            let hx = tx + m.width_str(&sub(&displayed, 0, rel_highlight));
            let right = self.x + self.width;
            out.push(Draw::Highlight {
                x0: cursor_x.min(right),
                y0: ty - 1,
                x1: (hx - 1).min(right),
                y1: ty + 1 + 9,
            });
        }
        if show_cursor {
            if insert {
                fill(out, cursor_x, ty - 1, cursor_x + 1, ty + 10, color);
            } else {
                text(
                    out,
                    Text::literal("_"),
                    cursor_x,
                    ty,
                    color,
                    self.text_shadow,
                );
            }
        }
        if self.focused {
            // `TextInputManager.setTextInputArea`, in GUI pixels: the caret
            // the input method's composition and its candidate window go to.
            // The chat and in-bed chat boxes and the pack screen's search are
            // `TextField`s; the other fields are an `EditBox` or a multiline
            // box, which report their own.
            crate::preedit::report_caret(cursor_x as f32, ty as f32, 10.0);
        }
    }
}

/// `ScreenRectangle.intersection`: the part of both rectangles, or
/// `ScreenRectangle.empty()` (`0, 0, 0, 0`, which clips everything) when they
/// do not overlap.
fn intersect(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    let rect = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    if rect[0] < rect[2] && rect[1] < rect[3] {
        rect
    } else {
        [0, 0, 0, 0]
    }
}

/// Paint the screen's contents and return its deferred tooltip's draw index.
/// The screen owner paints that tooltip after its foreground render boundary.
pub fn paint(batch: &mut HudBatch, atlas: &HudAtlas, draws: &[Draw]) -> Option<usize> {
    // `GuiGraphicsExtractor.ScissorStack`: a scissor clips what is drawn since
    // it opened, cut to the screen while none is open and to the one around it
    // otherwise; closing it puts the enclosing one back.
    let screen = [0, 0, batch.width as i32, batch.height as i32];
    let mut clips: Vec<(usize, [i32; 4])> = Vec::new();
    let mut tooltip = None;
    for (index, d) in draws.iter().enumerate() {
        match d {
            Draw::Sprite {
                sprite,
                x,
                y,
                w,
                h,
                color,
            } => crate::ui::nine_slice(
                batch,
                atlas,
                &format!("gui/sprites/{sprite}"),
                *x as f32,
                *y as f32,
                *w as f32,
                *h as f32,
                crate::hud_layout::abgr(*color as u32),
            ),
            Draw::Blit {
                texture,
                x,
                y,
                w,
                h,
                u,
                v,
                src,
                tex,
                color,
            } => {
                let texture = texture.strip_prefix("minecraft:").unwrap_or(texture);
                let texture = texture
                    .trim_start_matches("textures/")
                    .trim_end_matches(".png");
                let key = if atlas.sprites.contains_key(texture) {
                    texture
                } else {
                    "misc/unknown_pack"
                };
                let color = crate::hud_layout::abgr(*color as u32);
                batch.pack_blit(
                    atlas,
                    texture,
                    [*x as f32, *y as f32, *w as f32, *h as f32],
                    [*u, *v, src[0] as f32, src[1] as f32],
                    [tex[0] as f32, tex[1] as f32],
                    color,
                    |batch| {
                        if src[0] == tex[0] && src[1] == tex[1]
                            || (*u == 0.0 && *v == 0.0 && src[0] <= tex[0] && src[1] <= tex[1])
                        {
                            if let Some(mut r) = atlas.sprites.get(key).copied() {
                                let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
                                r.u1 = r.u0 + du * src[0] as f32 / tex[0] as f32;
                                r.v1 = r.v0 + dv * src[1] as f32 / tex[1] as f32;
                                batch.rect_uv(*x as f32, *y as f32, *w as f32, *h as f32, r, color);
                            }
                        } else {
                            crate::ui::tiled(
                                batch,
                                atlas,
                                key,
                                *x as f32,
                                *y as f32,
                                *w as f32,
                                *h as f32,
                                tex[0] as f32,
                                color,
                            );
                        }
                    },
                );
            }
            Draw::Fill {
                x0,
                y0,
                x1,
                y1,
                color,
            } => batch.fill(
                atlas,
                *x0 as f32,
                *y0 as f32,
                (x1 - x0) as f32,
                (y1 - y0) as f32,
                crate::hud_layout::abgr(*color as u32),
            ),
            Draw::Highlight { x0, y0, x1, y1 } => {
                let (a, b) = ((*x0).min(*x1), (*x0).max(*x1));
                batch.text_highlight(
                    atlas,
                    (a as f32, *y0 as f32, (b - a) as f32, (y1 - y0) as f32),
                    true,
                );
            }
            Draw::Text {
                text,
                x,
                y,
                color,
                shadow,
            } => {
                batch.text_styled(
                    atlas,
                    text,
                    *x as f32,
                    *y as f32,
                    crate::hud_layout::abgr(*color as u32),
                    *shadow,
                );
            }
            Draw::Scissor { x0, y0, x1, y1 } => {
                let outer = clips.last().map_or(screen, |&(_, rect)| rect);
                clips.push((batch.vertices.len(), intersect(outer, [*x0, *y0, *x1, *y1])));
            }
            Draw::NoScissor => {
                if let Some((start, [x0, y0, x1, y1])) = clips.pop() {
                    batch.clip_since(start, x0 as f32, y0 as f32, x1 as f32, y1 as f32);
                }
            }
            Draw::Tooltip { .. } => tooltip = Some(index),
        }
    }
    tooltip
}

/// Paint the tooltip deferred by [`paint`], borrowing the same draw list.
pub fn paint_tooltip(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    draws: &[Draw],
    tooltip: Option<usize>,
) {
    if let Some(index) = tooltip
        && let Draw::Tooltip { lines, x, y } = &draws[index]
    {
        crate::ui::tooltip(batch, atlas, lines, (*x as f32, *y as f32));
    }
}

#[cfg(test)]
mod button_label_tests;

#[cfg(test)]
mod scissor_tests;

#[cfg(test)]
mod max_length_tests;

#[cfg(test)]
pub(crate) mod test_hash;

#[cfg(test)]
mod split_tests;
