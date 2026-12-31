/// The world or the menu's background, veiled.
pub(crate) fn backdrop(batch: &mut HudBatch, atlas: &HudAtlas, in_world: bool) {
    let (w, h) = (batch.width, batch.height);
    ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
    style::veil_over(batch, atlas, [0.0, 0.0, w, h], in_world);
}

/// The mark and the screen's name over the search field.
pub(crate) fn mark(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, title: &str) {
    let (x, y) = (cols.side_x, cols.side_y);
    style::fill(batch, atlas, [x, y + 2.0, 6.0, 6.0], style::accent());
    let horizon = Text::literal("Horizon");
    batch.text_styled(atlas, &horizon, x + 10.0, y, style::WHITE, true);
    let title = Text::literal(title);
    batch.text_styled(atlas, &title, x, y + 10.0, style::muted(), true);
}

fn register_tab(
    name: &str,
    rect: [f32; 4],
    (has, open, focused): (bool, bool, bool),
    cursor: (f32, f32),
) -> bool {
    let [x, y, w, h] = rect;
    crate::widgets::record(name, rect, has);
    let hover = has && ui::hovered(cursor, x, y, w, h);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(name.to_owned(), rect, has)
            .hovered(hover)
            .focused(focused)
    });
    crate::widgets::widget_cursor(hover, has);
    if has {
        crate::widgets::target_as(rect, crate::widgets::Kind::Tab(open));
    }
    hover
}

fn fit_tab<'a>(atlas: &HudAtlas, label: &'a str, room: f32) -> Cow<'a, str> {
    // Keep the localized separator and count intact. The narrator still gets the full title.
    if atlas.font.width(label) <= room {
        return Cow::Borrowed(label);
    }
    let (name, _) = name_and_value(label);
    let suffix = &label[name.len()..];
    let short = style::fit(atlas, &name, room - atlas.font.width(suffix));
    Cow::Owned(format!("{short}{suffix}"))
}

/// A page in the page list: the open page on a plate with the accent's bar beside it, the
/// others bare text. `has`: something to show under it.
pub(crate) fn page_tab(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    name: &str,
    (has, open, focused): (bool, bool, bool),
    cursor: (f32, f32),
    draw_open_bg: bool,
) {
    let [px, py, pw, ph] = rect;
    let hover = register_tab(name, rect, (has, open, focused), cursor);
    if open && draw_open_bg {
        style::open_page(batch, atlas, rect);
    }
    let color = match (open || hover, has) {
        (true, _) => style::WHITE,
        (false, true) => style::soft(),
        (false, false) => style::muted(),
    };
    let ty = py + ((ph - 8.0) / 2.0).floor();
    // Keep a short count on a tab legible before resorting to an ellipsis.
    let room = pw - 12.0;
    let name = fit_tab(atlas, name, room / 0.875);
    let scale = (room / atlas.font.width(&name)).min(1.0);
    batch.text_styled_scaled(
        atlas,
        &Text::literal(name),
        px + 8.0,
        ty,
        color,
        true,
        scale,
    );
    if focused {
        style::ring(batch, atlas, rect, style::WHITE);
    }
}

/// The search field, with its hint or clear button.
pub(crate) fn search_field(
    search: &mut ui::EditBox,
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    cursor: (f32, f32),
    focused: bool,
) {
    let rect = cols.search();
    style::well(batch, atlas, rect);
    search.focused = focused;
    let [x, y, w, h] = rect;
    let clear = cols.clear();
    (search.x, search.y) = (x + 5.0, y + ((h - 8.0) / 2.0).floor());
    search.width = clear[0] - search.x;
    search.text_color = style::WHITE;
    // The whole field, but for the clear button while it shows: a click there must not press it.
    let frame = [
        x,
        y,
        if search.value.is_empty() {
            w
        } else {
            clear[0] - x
        },
        h,
    ];
    search.frame = Some(frame);
    let hovered = search.hovered_at(cursor);
    search.draw_hovered(batch, atlas, None, hovered);
    if search.value.is_empty() && !focused {
        let hint = Text::literal(search.message.clone());
        batch.text_styled(atlas, &hint, x + 5.0, search.y, style::muted(), true);
    }
    if !search.value.is_empty() {
        let hover = ui::hovered(cursor, clear[0], clear[1], clear[2], clear[3]);
        crate::widgets::widget_cursor(hover, true);
        let color = if hover { style::WHITE } else { style::muted() };
        let cy = y + ((h - 8.0) / 2.0).floor();
        ui::centered_text(
            batch,
            atlas,
            &Text::literal("×"),
            clear[0],
            cy,
            clear[2],
            color,
        );
    }
    if focused {
        style::ring(batch, atlas, frame, style::WHITE);
    }
}

/// The open page's name (or the search's) and rule, over its already-painted plate.
pub(crate) fn plate(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, heading: &str) {
    let [px, py, pw, _] = cols.plate;
    let heading = Text::literal(style::fit(atlas, heading, pw - 24.0));
    batch.text_styled(atlas, &heading, px + 12.0, py + 10.0, style::WHITE, true);
    style::heading_rule(batch, atlas, [px + 8.0, py + 24.0, pw - 16.0, 1.0]);
}

/// The list, clipped to its view: each group's panel, then its names and rows on it. `row`
/// draws a setting at its `y`; `page_name` names a page, in the player's language.
pub(crate) fn list<P: Copy, S: Copy>(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    lines: &[Line<P, S>],
    scroll: f32,
    page_name: impl Fn(P) -> String,
    mut row: impl FnMut(&mut HudBatch, S, f32),
) {
    let start = batch.vertices.len();
    let mark = crate::widgets::targets_mark();
    let row_y = |line: &Line<P, S>| cols.top + line.y - scroll;
    let shows = |y: f32, h: f32| y + h > cols.top && y < cols.bottom;
    for line in lines {
        let y = row_y(line);
        if let Some((_, panel)) = line.group
            && shows(y + style::GROUP_ROW, panel)
        {
            let rect = [cols.list_x, y + style::GROUP_ROW, cols.list_w, panel];
            style::group(batch, atlas, rect);
        }
    }
    // A group's first row, which has no rule over it.
    let mut first = false;
    for line in lines {
        let y = row_y(line);
        let after_name = std::mem::replace(&mut first, line.group.is_some());
        if !shows(y, line.h()) {
            continue;
        }
        let Some(setting) = line.setting else {
            let (name, color, dy) = match line.group {
                Some((name, _)) => (lang::get(name), style::muted(), 3.0),
                None => (page_name(line.page), style::accent(), 4.0),
            };
            let name = Text::literal(name);
            batch.text_styled(atlas, &name, cols.list_x + 2.0, y + dy, color, true);
            continue;
        };
        if !after_name && !line.beside {
            let rule = [cols.list_x + 8.0, y - 1.0, cols.list_w - 16.0, 1.0];
            style::rule(batch, atlas, rule);
        }
        row(batch, setting, y);
    }
    if lines.is_empty() {
        let none = Text::literal(lang::get("No settings match."));
        batch.text_styled(
            atlas,
            &none,
            cols.list_x + 2.0,
            cols.top + 4.0,
            style::muted(),
            true,
        );
    }
    batch.clip_since(
        start,
        cols.list_x,
        cols.top,
        cols.list_x + cols.list_w,
        cols.bottom,
    );
    crate::widgets::clip_targets(mark, cols.top, cols.bottom);
}

/// A control's label as its name and its value ("Render Distance" and "12 chunks").
pub(crate) fn name_and_value(label: &str) -> (String, Option<String>) {
    // `options.generic_value` ("%s: %s") joins vanilla's; Horizon's use ": " too.
    let format = lang::get("options.generic_value");
    let sep = format
        .split("%s")
        .nth(1)
        .filter(|sep| !sep.is_empty() && label.contains(*sep))
        .unwrap_or(": ");
    match label.split_once(sep) {
        Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
        None => (label.to_owned(), None),
    }
}

/// A slider's position one step on: a step of its own, or a pixel of its `width` wide track.
pub(crate) fn slider_step(pos: f32, steps: Option<u32>, width: f32, forward: bool) -> f32 {
    if let Some(steps) = steps {
        let steps = steps as f32;
        let current = (pos * steps).round();
        let next = if forward {
            current + 1.0
        } else {
            current - 1.0
        };
        (next / steps).clamp(0.0, 1.0)
    } else {
        let delta = 1.0 / (width - 8.0).max(1.0);
        if forward {
            (pos + delta).min(1.0)
        } else {
            (pos - delta).max(0.0)
        }
    }
}

/// A setting's row as the screen reads it.
pub(crate) struct RowView<'a> {
    pub(crate) agent_id: Option<&'static str>,
    /// The whole caption ("Render Distance: 12 chunks"), for the narrator.
    pub(crate) label: &'a str,
    pub(crate) name: &'a str,
    pub(crate) value: Option<&'a str>,
    pub(crate) switch: Option<bool>,
    pub(crate) slider: Option<f32>,
    /// Can be used now.
    pub(crate) live: bool,
    pub(crate) inactive: bool,
    pub(crate) hover: bool,
    pub(crate) focused: bool,
    /// Its slider is being dragged.
    pub(crate) held: bool,
    /// A key binding, drawn as a button rather than a value between arrows: whether it waits for
    /// its key.
    pub(crate) key: Option<bool>,
    /// A short note beside the control, in the warning colour.
    pub(crate) tag: Option<&'a str>,
    /// Where the row takes a controller's focus and a scripted press: short of the parts of it
    /// that are pressed by themselves. The focus is outlined round the whole row.
    pub(crate) target: [f32; 4],
    /// Its choices, all shown, and where each is (`segment_rects`).
    pub(crate) segments: Option<(&'a Segments, &'a [[f32; 4]])>,
    /// The pointer, over the list.
    pub(crate) pointer: Option<(f32, f32)>,
    /// How far in its name starts, for a setting of the row above.
    pub(crate) indent: f32,
    /// The colours its slider goes through.
    pub(crate) ramp: Option<&'a [u32]>,
    /// A colour's sample, and whether its picker is open.
    pub(crate) sample: Option<(style::Swatch, bool)>,
}

/// A setting's row at `y`, its name on the left and its control on the right.
pub(crate) fn row(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, y: f32, view: &RowView) {
    let &RowView {
        agent_id,
        label,
        name,
        value,
        switch,
        slider,
        live,
        inactive,
        hover,
        focused,
        held,
        key,
        tag,
        target,
        segments,
        pointer,
        indent,
        ramp,
        sample,
    } = view;
    let rect = cols.row(y);
    let (tx, tw) = cols.track();
    let (sx, sw) = cols.slider();
    let right = tx + tw;
    let control = [
        tx,
        y + (style::ROW - style::CONTROL_H) / 2.0,
        tw,
        style::CONTROL_H,
    ];
    let active = live && (hover || focused || held);
    if active {
        self::lit(batch, atlas, rect);
    }
    // AbstractSliderButton.handleCursor: a dragged slider resizes, buttons point.
    if slider.is_some() {
        crate::widgets::slider_cursor(hover, live, held);
    } else {
        crate::widgets::widget_cursor(hover, live);
    }
    // The control socket's widget tree, the narrator and a controller's focus.
    let kind = match slider {
        Some(value) => crate::widgets::Kind::Slider {
            value,
            track: [sx + style::SLIDER_END, sw - 2.0 * style::SLIDER_END],
        },
        None => crate::widgets::Kind::Button,
    };
    crate::widgets::record_with_id(agent_id, label, target, live, kind);
    crate::widgets::narratable(|| {
        match (switch, slider) {
            (Some(on), _) => {
                crate::widgets::Narratable::checkbox(name.to_owned(), on, target, live)
            }
            (_, Some(_)) => crate::widgets::Narratable::slider(label.to_owned(), target, live),
            _ => crate::widgets::Narratable::button(label.to_owned(), target, live),
        }
        .hovered(hover)
        .focused(focused)
    });
    if live {
        crate::widgets::target_as(target, kind);
        if target != rect {
            crate::widgets::outlined_by(target, rect);
        }
    }
    let color = if live && !inactive {
        style::WHITE
    } else {
        style::muted()
    };
    let ty = y + ((style::ROW - 8.0) / 2.0).floor();
    let lit = live && (hover || held);
    let left = rect[0] + style::INSET + indent;
    // An action (Calibrate...) is a button across the row, as vanilla's lists have them.
    if switch.is_none() && slider.is_none() && value.is_none() {
        let wide = [left, control[1], right - left, style::CONTROL_H];
        style::button(batch, atlas, wide, &Text::literal(name), (lit, live, false));
    } else {
        let value = value.unwrap_or_default();
        // A warning tag takes its room from the name, before the control.
        // Where the control starts, and the value's text for a slider at rest.
        let start = match (switch, slider) {
            (Some(_), _) => right - style::CONTROL_H,
            (None, Some(_)) => sx,
            (None, None) => match segments {
                Some((_, rects)) => rects.first().map_or(right, |r| r[0]),
                None if sample.is_some() => code_rect(cols, y)[0],
                None => right - style::value_w(atlas, value),
            },
        };
        let tag = tag
            .filter(|_| live)
            .map(|t| style::fit(atlas, t, (start - left - 12.0) / 2.0));
        let tag = tag.as_deref();
        let tag_w = tag.map_or(0.0, |tag| atlas.font.width(tag) + 6.0);
        match (switch, slider) {
            (Some(on), _) => style::checkbox(batch, atlas, right, y, on, (lit, live)),
            (None, Some(position)) => {
                let value = Text::literal(value);
                let whole = [sx, control[1], right - sx, style::CONTROL_H];
                match ramp {
                    Some(ramp) => {
                        style::ramp_slider(batch, atlas, whole, &value, position, ramp, lit)
                    }
                    None => style::slider(batch, atlas, whole, &value, position, (lit, live)),
                }
            }
            (None, None) if let Some((sample, open)) = sample => {
                let rect = style::colour_sample(right, y);
                style::swatch(batch, atlas, rect, sample, (open, lit));
            }
            (None, None) if let Some((segments, rects)) = segments => {
                segments.draw(batch, atlas, rects, value, (live, pointer));
            }
            (None, None) if key.is_some() => {
                let value = Text::literal(value);
                let value = match key {
                    Some(true) => value.with_color(crate::text::YELLOW),
                    _ => value,
                };
                let chip = style::value_rect(start, right, y);
                style::button(batch, atlas, chip, &value, (lit, live, false));
            }
            (None, None) => {
                let value = Text::literal(value);
                style::cycler(
                    batch,
                    atlas,
                    style::value_rect(start, right, y),
                    &value,
                    (lit, live),
                );
            }
        }
        if let Some(tag) = tag {
            let tx = start - 6.0 - atlas.font.width(tag);
            batch.text_styled(
                atlas,
                &Text::literal(tag.to_owned()),
                tx,
                ty,
                style::warn(),
                true,
            );
        }
        // The name, cut short before the control and its tag where a translation runs long.
        let room = start - tag_w - 6.0 - left;
        let shown = Text::literal(style::fit(atlas, name, room));
        batch.text_styled(atlas, &shown, left, ty, color, true);
    }
    if focused {
        style::ring(
            batch,
            atlas,
            [rect[0] + 1.0, y, rect[2] - 2.0, style::ROW],
            style::WHITE,
        );
    }
}

/// A binding's reset button, at the end of its row at `y`.
fn reset_rect(cols: &Columns, y: f32) -> [f32; 4] {
    let right = cols.list_x + cols.list_w - RESET_INSET;
    [right - RESET_W, y + RESET_INSET, RESET_W, style::CONTROL_H]
}

/// Where `row`'s reset is, for a row that has one.
fn reset_of<R>(row: &Row<R>, cols: &Columns, y: f32) -> Option<[f32; 4]> {
    let shown = row.binding().is_some_and(|b| b.reset.shown());
    shown.then(|| reset_rect(cols, y))
}
/// What takes the focus on `row`: all a press on it takes, but short of its segments, which take
/// one by themselves. It stays the same size when the value changes, so the focus stays on it.
fn target_rect<R>(row: &Row<R>, cols: &Columns, y: f32) -> [f32; 4] {
    let [x, ry, w, h] = row_rect(row, cols, y);
    if row.segments.is_some() {
        return [x, ry, SEGMENTS_TARGET_W, h];
    }
    [x, ry, w, h]
}
/// Where the choices of a row that shows them all are, ending where its control does: `None`
/// where they don't fit beside its name (a translation, a narrow window), and it steps through
/// them between `<` `>` instead. A value that is none of them has a place after them.
fn segment_rects<R>(
    row: &Row<R>,
    atlas: &HudAtlas,
    cols: &Columns,
    y: f32,
) -> Option<Vec<[f32; 4]>> {
    let segments = row.segments.as_ref()?;
    let value = row.value_text().unwrap_or_default();
    let other = segments.picked.is_none().then_some(value.as_str());
    let labels = segments.choices.iter().map(|c| c.0.as_str()).chain(other);
    let widths: Vec<f32> = labels.map(|l| style::segment_w(atlas, l)).collect();
    let (tx, tw) = cols.track();
    let mut x = tx + tw - widths.iter().sum::<f32>();
    let name_end = cols.list_x + style::INSET + atlas.font.width(&row.name);
    if x < name_end + style::INSET {
        return None;
    }
    let top = y + (style::ROW - style::CONTROL_H) / 2.0;
    let place = |w: f32| {
        let rect = [x, top, w, style::CONTROL_H];
        x += w;
        rect
    };
    Some(widths.into_iter().map(place).collect())
}

/// What a row takes a press on: all of it but a binding's reset.
fn row_rect<R>(row: &Row<R>, cols: &Columns, y: f32) -> [f32; 4] {
    if let Some(slot) = row.slot {
        return slot_rect(row, cols, y, slot);
    }
    let resets = row.binding().is_some_and(|b| b.reset.shown());
    let [x, y, w, _] = short_of_reset(cols, y, resets);
    [x, y, w, row.h()]
}
/// Where a row sharing its line is: a palette's colours tile the width of the field under them.
fn slot_rect<R>(row: &Row<R>, cols: &Columns, y: f32, slot: (usize, usize)) -> [f32; 4] {
    if !matches!(row.value, Value::Swatch { .. }) {
        return cols.slot(y, slot);
    }
    let [x, _, w, _] = field_rect(cols, y);
    let each = w / slot.1.max(1) as f32;
    [x + slot.0 as f32 * each, y, each, style::ROW]
}
/// Where a [`Value::Field`]'s colours are in its row at `y`.
fn field_rect(cols: &Columns, y: f32) -> [f32; 4] {
    let [x, y, w, _] = cols.row(y);
    let inset = style::INSET + SUB_INDENT;
    [x + inset, y + 4.0, w - inset - style::INSET, FIELD_H - 8.0]
}
/// What a press at `(x, y)` picks on the field at `rect`: from its left and from its bottom, 0 to
/// 1 each, its edge for a drag past it.
fn field_at([rx, ry, rw, rh]: [f32; 4], (x, y): (f32, f32)) -> (f32, f32) {
    let across = ((x - rx) / rw).clamp(0.0, 1.0);
    (across, 1.0 - ((y - ry) / rh).clamp(0.0, 1.0))
}
/// The row at `y`, short of its reset button where it has one.
fn short_of_reset(cols: &Columns, y: f32, resets: bool) -> [f32; 4] {
    let [x, y, w, h] = cols.row(y);
    let w = if resets { w - RESET_W - RESET_GAP } else { w };
    [x, y, w, h]
}

/// A row's lit background while it is pointed at or focused.
/// It keeps a pixel clear on every side, of its group's panel and of the rules.
fn lit(batch: &mut HudBatch, atlas: &HudAtlas, [x, y, w, _]: [f32; 4]) {
    style::lit(batch, atlas, [x + 1.0, y + 1.0, w - 2.0, style::ROW - 2.0]);
}

/// A value to read ([`Value::Read`]) at `y`: its name, and the value at the right, cut short to
/// fit. `(label, name, value)`; `(hover, focused)`.
fn read_row(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    y: f32,
    (label, name, value): (&str, &str, &str),
    (hover, focused): (bool, bool),
    tint: Option<u32>,
) {
    let rect = cols.row(y);
    crate::widgets::record(label, rect, true);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(label.to_owned(), rect, true)
            .hovered(hover)
            .focused(focused)
    });
    crate::widgets::target(rect);
    if hover || focused {
        lit(batch, atlas, rect);
    }
    let ty = y + ((style::ROW - 8.0) / 2.0).floor();
    let left = rect[0] + style::INSET;
    let name_w = atlas.font.width(name);
    let shown = Text::literal(name.to_owned());
    batch.text_styled(atlas, &shown, left, ty, style::WHITE, true);
    let room = rect[2] - 2.0 * style::INSET - name_w - 8.0;
    let value = style::fit(atlas, value, room);
    let vx = rect[0] + rect[2] - style::INSET - atlas.font.width(&value);
    batch.text_styled(
        atlas,
        &Text::literal(value),
        vx,
        ty,
        tint.unwrap_or_else(style::soft),
        true,
    );
    if focused {
        style::ring(
            batch,
            atlas,
            [rect[0] + 1.0, y, rect[2] - 2.0, style::ROW],
            style::WHITE,
        );
    }
}

/// A row sharing its line with others: a button across its share of the width (underlined in its
/// tint), or a note's text centred in it.
fn slot_row<R>(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    row: &Row<R>,
    rect: [f32; 4],
    (hover, focused): (bool, bool),
) {
    let [x, y, w, h] = rect;
    if row.value == Value::Note {
        crate::widgets::record(&row.name, rect, false);
        crate::widgets::narratable(|| crate::widgets::Narratable::text(row.name.clone(), rect));
        let shown = style::fit(atlas, &row.name, w - 4.0);
        let tx = x + ((w - atlas.font.width(&shown)) / 2.0).floor();
        let ty = y + ((h - 8.0) / 2.0).floor();
        let colour = row.tint.unwrap_or_else(style::muted);
        batch.text_styled(atlas, &Text::literal(shown), tx, ty, colour, true);
        return;
    }
    crate::widgets::record_with_id(
        row.agent_id,
        &row.name,
        rect,
        row.live,
        crate::widgets::Kind::Button,
    );
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(row.name.clone(), rect, row.live)
            .hovered(hover)
            .focused(focused)
    });
    crate::widgets::widget_cursor(hover, row.live);
    crate::widgets::target(rect);
    let lit = (hover || focused) && row.live;
    if let Value::Swatch { sample, picked } = row.value {
        let sample_rect = [x + 2.0, y + 4.0, w - 4.0, h - 8.0];
        style::swatch(batch, atlas, sample_rect, sample, (picked, lit));
        if focused {
            style::ring(batch, atlas, rect, style::WHITE);
        }
        return;
    }
    style::button_with_room(
        batch,
        atlas,
        rect,
        &Text::literal(row.name.clone()),
        (lit, row.live, false),
        0.0,
    );
    if let Some(tint) = row.tint {
        style::fill(batch, atlas, [x + 1.0, y + h - 3.0, w - 2.0, 2.0], tint);
    }
    if focused {
        style::ring(batch, atlas, rect, style::WHITE);
    }
}

/// A controller binding's row as the shell reads it ([`Shown::Pad`]).
struct PadRow<'a> {
    /// The whole caption, for the narrator and the widget tree.
    label: &'a str,
    name: &'a str,
    /// What the strip says, for the narrator.
    hint: &'a str,
    glyph: Option<Glyph>,
    waits: bool,
    shared: bool,
    reset: Reset,
    live: bool,
    /// The row and its reset: pointed at, focused.
    hover: (bool, bool),
    focus: (bool, bool),
}

/// A controller binding's row at `y`: its name, a chip with the bound button's art ("Not Bound"
/// while nothing is), marked "> <" in yellow while it waits and "[ ]" while its button does
/// something else too, and its reset at the end.
fn pad_row(batch: &mut HudBatch, atlas: &HudAtlas, cols: &Columns, y: f32, view: &PadRow) {
    let &PadRow {
        label,
        name,
        hint,
        glyph,
        waits,
        shared,
        reset,
        live,
        hover: (hover, reset_hover),
        focus: (focused, reset_focused),
    } = view;
    let rect = short_of_reset(cols, y, reset.shown());
    if live && (hover || focused) {
        lit(batch, atlas, rect);
    }
    crate::widgets::widget_cursor(hover, live);
    crate::widgets::record(label, rect, live);
    crate::widgets::narratable(|| {
        let mut n = crate::widgets::Narratable::button(label.to_owned(), rect, live)
            .hovered(hover)
            .focused(focused);
        n.hint = Some(hint.to_owned());
        n
    });
    if live {
        crate::widgets::target(rect);
    }
    // The chip: the button's art, or its name where there is no art or nothing is bound.
    let art = glyph.filter(|g| pad_glyph::art(atlas, *g).is_some());
    let text = match glyph {
        Some(g) => g.text().into_owned(),
        None => lang::get(NOT_BOUND),
    };
    let inner = match art {
        Some(g) => pad_glyph::width(atlas, g),
        None => atlas.font.width(&text),
    };
    let marks = match (waits, shared) {
        (true, _) => Some((">", "<")),
        (false, true) => Some(("[", "]")),
        (false, false) => None,
    };
    let mark_w = marks.map_or(0.0, |(open, close)| {
        atlas.font.width(open) + atlas.font.width(close) + 2.0 * PAD_MARK_GAP
    });
    let chip_w = (inner + mark_w + PAD_CHIP_PAD).max(PAD_CHIP_W);
    let chip = [
        rect[0] + rect[2] - chip_w - 2.0,
        y + (style::ROW - style::CONTROL_H) / 2.0,
        chip_w,
        style::CONTROL_H,
    ];
    // Text in the chip only where there is no art, yellow with its marks.
    let face = match (art, marks) {
        (Some(_), _) => Text::literal(String::new()),
        (None, Some(_)) => Text::literal(text).with_color(crate::text::YELLOW),
        (None, None) => Text::literal(text),
    };
    style::button(batch, atlas, chip, &face, (live && hover, live, false));
    let ty = y + ((style::ROW - 8.0) / 2.0).floor();
    let middle = chip[0] + chip[2] / 2.0;
    if let Some(g) = art {
        pad_glyph::draw(batch, atlas, g, (middle - inner / 2.0 + 1.0).floor(), ty);
    }
    if let Some((open, close)) = marks {
        let yellow = |mark: &str| Text::literal(mark.to_owned()).with_color(crate::text::YELLOW);
        let left = middle - inner / 2.0 - PAD_MARK_GAP - atlas.font.width(open);
        batch.text_styled(atlas, &yellow(open), left.floor(), ty, style::WHITE, true);
        let right = middle + inner / 2.0 + PAD_MARK_GAP;
        batch.text_styled(atlas, &yellow(close), right.ceil(), ty, style::WHITE, true);
    }
    let left = rect[0] + style::INSET;
    let color = if live { style::WHITE } else { style::muted() };
    let shown = Text::literal(style::fit(atlas, name, chip[0] - 6.0 - left));
    batch.text_styled(atlas, &shown, left, ty, color, true);
    if focused {
        style::ring(batch, atlas, rect, style::WHITE);
    }
    if !reset.shown() {
        return;
    }
    // The reset: a target only where it would do something.
    let resets = live && reset == Reset::Changed;
    let reset = reset_rect(cols, y);
    let reset_label = lang::get("controls.reset");
    let reset_hover = resets && reset_hover;
    crate::widgets::widget_cursor(reset_hover, resets);
    crate::widgets::record(&reset_label, reset, resets);
    crate::widgets::narratable(|| {
        let what = lang::tr("narrator.controls.reset", &[&name]);
        crate::widgets::Narratable::button(what, reset, resets)
            .hovered(reset_hover)
            .focused(reset_focused)
    });
    if resets {
        crate::widgets::target(reset);
    }
    let shown = Text::literal(reset_label);
    style::button(batch, atlas, reset, &shown, (reset_hover, resets, false));
    if reset_focused {
        style::ring(batch, atlas, reset, style::WHITE);
    }
}

/// Lines a screen shows under its page list (`Screen::side`), from the place of the `below`th page.
fn side_lines(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    below: usize,
    lines: &[String],
) {
    let [x, y, w, _] = cols.page(below);
    for (i, line) in lines.iter().enumerate() {
        let rect = [
            x + SIDE_INSET,
            y + SIDE_INSET + i as f32 * SIDE_LINE_H,
            w - 2.0 * SIDE_INSET,
            8.0,
        ];
        crate::widgets::record(line, rect, false);
        let shown = Text::literal(style::fit(atlas, line, rect[2]));
        batch.text_styled(atlas, &shown, rect[0], rect[1], style::muted(), true);
    }
}
/// A line under the page list: its inset, and its height.
const SIDE_INSET: f32 = 2.0;
const SIDE_LINE_H: f32 = 10.0;
/// A line naming a section of the page list, from the top of its place.
const HEADING_Y: f32 = 6.0;
/// What the narrator and the widget tree call the collapsed row's arrows: vanilla's words.
const PREVIOUS_PAGE: &str = "spectatorMenu.previous_page";
const NEXT_PAGE: &str = "spectatorMenu.next_page";

/// What a place in the page list is: a page, or, in its collapsed row, the shown page's name or
/// an arrow to the page before or after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Tab,
    Shown,
    Prev,
    Next,
}

/// The page list as laid out (`Shell::page_list`).
#[derive(Clone, Debug)]
pub(crate) struct PageList<P> {
    /// Where each page is picked, and as what.
    places: Vec<(P, [f32; 4], Part)>,
    /// The lines naming a section, and where.
    headings: Vec<(String, [f32; 4])>,
    /// The last section collapsed into one row, when the pages don't all fit, and its page.
    strip: Option<(tabs::Strip, P)>,
    /// The page it lights.
    lit: Option<P>,
    /// How many places it takes down the column.
    used: usize,
}
impl<P> Default for PageList<P> {
    fn default() -> Self {
        Self {
            places: Vec::new(),
            headings: Vec::new(),
            strip: None,
            lit: None,
            used: 0,
        }
    }
}

/// A place to pick in the collapsed row: the shown page's name, or an arrow to the page before
/// or after, for the pointer, the keyboard, a controller's focus and its bumpers (a `Tab` target,
/// lit for the open page), and the widget tree and narrator under `name`. The row draws the text
/// (`tabs::draw`); focused, `ring` is drawn round.
fn strip_place(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    (rect, ring): ([f32; 4], [f32; 4]),
    name: &str,
    (has, open, focused): (bool, bool, bool),
    cursor: (f32, f32),
) {
    register_tab(name, rect, (has, open, focused), cursor);
    if focused {
        style::ring(batch, atlas, ring, style::WHITE);
    }
}

/// A line naming the section of the page list under it, at the place `rect`.
fn heading(batch: &mut HudBatch, atlas: &HudAtlas, text: &str, [x, y, w, _]: [f32; 4]) {
    let rect = [x + SIDE_INSET, y + HEADING_Y, w - 2.0 * SIDE_INSET, 8.0];
    crate::widgets::record(text, rect, false);
    let shown = Text::literal(style::fit(atlas, text, rect[2]));
    batch.text_styled(atlas, &shown, rect[0], rect[1], style::muted(), true);
}

/// Vanilla's scroller, inside the panel's right edge, sized as `ui::Scroll` drags it.
pub(crate) fn scroller(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    content: f32,
    scroll: f32,
) {
    if !cols.scrolls() {
        return;
    }
    let Some((y, bar)) = ui::scrollbar_thumb(cols.top, cols.bottom, content, scroll) else {
        return;
    };
    let x = cols.bar_x();
    let height = cols.bottom - cols.top;
    crate::widgets::scroll_area(
        [
            cols.list_x,
            cols.top,
            x + style::SCROLLER_W - cols.list_x,
            height,
        ],
        scroll,
        content - height,
    );
    let track = [x, cols.top, style::SCROLLER_W, height];
    style::scroller(batch, atlas, track, [x, y, style::SCROLLER_W, bar]);
}

/// The last line that fits of a description with more to say: it doesn't just stop.
fn cut_off(line: &str) -> String {
    format!("{}…", line.trim_end())
}

/// The strip's text under its first line.
pub(crate) fn dock_note(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cols: &Columns,
    text: String,
    warning: Option<&str>,
    color: u32,
) {
    let [x, y, w, _] = cols.dock;
    // A warning is its own first line, in the warning colour, so a long description cannot
    // push it out of the strip.
    let used = warning.is_some() as usize;
    if let Some(warning) = warning {
        let warning = style::fit(atlas, warning, w - 24.0);
        batch.text_styled(
            atlas,
            &Text::literal(warning),
            x + 12.0,
            y + 20.0,
            style::warn(),
            true,
        );
    }
    let room = cols.note_lines.saturating_sub(used);
    let lines = atlas.font.split(&Text::literal(text), w - 24.0);
    let cut = lines.len() > room;
    for (i, line) in lines.iter().take(room).enumerate() {
        let marked = (cut && i + 1 == room).then(|| Text::literal(cut_off(&line.plain())));
        batch.text_styled(
            atlas,
            marked.as_ref().unwrap_or(line),
            x + 12.0,
            y + 20.0 + (used + i) as f32 * NOTE_LINE_H,
            color,
            true,
        );
    }
}

/// Done, Undo or Apply at the foot of the page list, registered for a controller. Its label
/// leaves `room` at its left for a controller's glyph: a button that declared its job gets one,
/// as vanilla's do (`ui::action_button`), which a half-width Undo or Apply needs.
pub(crate) fn foot_button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    cursor: (f32, f32),
    (focused, primary): (bool, bool),
    room: f32,
) {
    let [x, y, w, h] = rect;
    let hovered = ui::hovered(cursor, x, y, w, h);
    let hover = hovered || focused;
    crate::widgets::record(&label.plain(), rect, true);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::button(label.plain(), rect, true)
            .hovered(hovered)
            .focused(focused)
    });
    crate::widgets::widget_cursor(hovered, true);
    crate::widgets::target(rect);
    style::button_with_room(batch, atlas, rect, label, (hover, true, primary), room);
}

/// Of the rows (their target, `y` and whether they can take the focus), those the keys reach.
/// Tab reaches all. The arrows (`near`) only reach the rows in view and the next live one past
/// either edge, which scrolls in, over any greyed ones: a row farther out sits under the tabs or
/// the buttons and would take the step from them.
pub(crate) fn reach<T>(
    rows: &[(T, f32, bool)],
    cols: &Columns,
    near: bool,
) -> std::ops::Range<usize> {
    let in_view = |y: f32| y + style::ROW > cols.top && y < cols.bottom;
    match rows.iter().position(|r| in_view(r.1)) {
        Some(first) if near => {
            let last = rows.iter().rposition(|r| in_view(r.1)).unwrap_or(first);
            let lo = rows[..first].iter().rposition(|r| r.2).unwrap_or(first);
            let hi = rows[last + 1..]
                .iter()
                .position(|r| r.2)
                .map_or(last, |i| last + 1 + i);
            lo..hi + 1
        }
        None if near => 0..0,
        _ => 0..rows.len(),
    }
}

/// Where Tab or Shift+Tab goes among `n` controls.
pub(crate) fn tab_step(n: usize, current: Option<usize>, shift: bool) -> usize {
    match (current, shift) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, false) => 0,
        (None, true) => n - 1,
    }
}

/// Where an arrow key goes among the controls. Nothing focused in view: going down, the first
/// setting from the view's top on (the next past its bottom where greyed rows fill it); going
/// up, the last one down to its bottom. `is_row`: a control that is a setting's row.
pub(crate) fn arrow_step<T: Copy>(
    controls: &[(T, [f32; 4])],
    current: Option<usize>,
    key: winit::keyboard::KeyCode,
    cols: &Columns,
    is_row: impl Fn(T) -> bool,
) -> Option<usize> {
    use crate::gamepad::Button as B;
    use winit::keyboard::KeyCode as K;
    let dir = match key {
        K::ArrowUp => B::DPadUp,
        K::ArrowDown => B::DPadDown,
        K::ArrowLeft => B::DPadLeft,
        _ => B::DPadRight,
    };
    match current {
        Some(i) => {
            let rects: Vec<[f32; 4]> = controls.iter().map(|f| f.1).collect();
            crate::gamepad::focus_step_rect(controls[i].1, dir, &rects)
        }
        None => {
            let mut rows = controls.iter().enumerate().filter(|(_, (t, _))| is_row(*t));
            let pick = if key == K::ArrowUp {
                rows.rfind(|(_, (_, [_, y, ..]))| *y + style::ROW <= cols.bottom)
            } else {
                rows.find(|(_, (_, [_, y, ..]))| *y >= cols.top)
            };
            pick.map(|(i, _)| i)
        }
    }
}

/// Scroll just enough to bring a row at `rect` into the list's view.
pub(crate) fn scroll_into_view(
    scroll: &mut ui::Scroll,
    [_, y, _, h]: [f32; 4],
    cols: &Columns,
    content: f32,
) {
    if y < cols.top {
        scroll.amount -= cols.top - y;
    } else if y + h > cols.bottom {
        scroll.amount += y + h - cols.bottom;
    }
    scroll.clamp(cols.top, cols.bottom, content);
}
