use super::*;

impl Screen {
    pub(super) fn draw_add_realm(&self, batch: &mut HudBatch, frame: Frame<'_>) {
        let SubScreen::AddRealm {
            scroll,
            content,
            rows: row_rects,
            trial,
            ..
        } = &self.subscreen
        else {
            return;
        };
        let Frame {
            atlas,
            cursor,
            w,
            h,
            cx,
            list_focused,
            ..
        } = frame;
        let t = crate::lang::get;
        // `RealmsPdpScreen`: the Realms header's logo, then the trial header and
        // the three feature rows (an 80x45 picture and 182-wide text), scrolling
        // between the header and the footer.
        if atlas.sprites.contains_key("gui/title/realms") {
            // The header's logo, as `draw_main` draws it.
            realms_logo(batch, atlas, cx, 5.0);
        } else {
            frame.label(batch, "mco.selectServer.purchase", 14.0);
        }
        // The footer is the default 33 tall: the list fills 44..h-33, its first
        // entry at 46 (`AbstractSelectionList.getFirstEntryY`). The band and its
        // two separators are the list's own.
        let (list_top, bottom) = (44.0, h - 33.0);
        let (top, bottom) = (46.0, bottom);
        let rx = ((w - PDP_ROW_WIDTH) / 2.0).floor();
        draw_list_panel(batch, atlas, w, list_top, bottom);
        // `PdpFeatureEntry.entryHeight`: the picture's 45 or the text, plus 16.
        let mut rows: Vec<(
            Option<&'static str>,
            &'static str,
            usize,
            Vec<String>,
            bool,
            f32,
        )> = Vec::new();
        for (image, title, descriptions) in pdp_entries() {
            // `PdpList.addHeader`: the trial note (`mco.pdp.trial.description`, with
            // its icon) only when the service says a trial is available.
            let descriptions = if title == "mco.pdp.trial.title" && !*trial {
                &[][..]
            } else {
                descriptions
            };
            // The font's lines are 9 apart (`wordWrapHeight`).
            let title_lines = wrap_lines(&t(title), atlas, PDP_TEXT_WIDTH);
            let mut lines = title_lines.clone();
            let mut height = title_lines.len() as f32 * 9.0 + 4.0;
            for description in descriptions {
                lines.push(String::new());
                height += 2.0;
                let wrapped = wrap_lines(&t(description), atlas, PDP_TEXT_WIDTH);
                height += wrapped.len() as f32 * 9.0;
                lines.extend(wrapped);
            }
            let header = image.is_empty();
            let row = if header {
                height + 16.0
            } else {
                height.max(45.0) + 16.0
            };
            let image = (!image.is_empty()).then_some(image);
            rows.push((image, title, title_lines.len(), lines, header, row));
        }
        let total: f32 = rows.iter().map(|row| row.5).sum();
        content.set(total);
        crate::ui::scrollbar(
            batch,
            atlas,
            rx + PDP_ROW_WIDTH + 8.0,
            list_top,
            bottom,
            total,
            scroll.amount,
        );
        // `ObjectSelectionList.extractListItems`: what the list draws is clipped to
        // its rectangle, so text never leaves the border.
        let first = batch.vertices.len();
        let mut y = top - scroll.amount;
        let mut rects: Vec<[f32; 4]> = Vec::new();
        let mut hovered_row = None;
        for (row, (image, title_key, title_lines, lines, header, height)) in rows.iter().enumerate()
        {
            rects.push([rx, y, PDP_ROW_WIDTH, *height]);
            if y + height >= top && y <= bottom {
                let hovered = crate::ui::hovered(cursor, rx, y, PDP_ROW_WIDTH, *height);
                if hovered {
                    hovered_row = Some(row);
                }
                if self.pdp_row == Some(row) {
                    // `AbstractSelectionList.extractSelection`: the row black, its
                    // outline white with the list focused and grey without.
                    batch.fill(
                        atlas,
                        rx,
                        y,
                        PDP_ROW_WIDTH,
                        *height,
                        if list_focused {
                            0xFFFF_FFFF
                        } else {
                            0xFF80_8080
                        },
                    );
                    batch.fill(
                        atlas,
                        rx + 1.0,
                        y + 1.0,
                        PDP_ROW_WIDTH - 2.0,
                        *height - 2.0,
                        0xFF00_0000,
                    );
                }
                if let Some(image) = image {
                    crate::ui::blit_sprite(
                        batch,
                        atlas,
                        image,
                        // `getContentX() + 4`, `getContentY() + 4` (the entry's
                        // content origin is its own +2).
                        rx + 6.0,
                        y + 6.0,
                        80.0,
                        45.0,
                        u32::MAX,
                    );
                }
                let mut text_y = y + 6.0;
                let mut after_gap = false;
                // `RealmsPdpScreen`'s constants: the trial title carries
                // UNDERLINE, the feature titles BOLD.
                let heading = if *title_key == "mco.pdp.trial.title" {
                    Text::translate(title_key, &[]).underlined()
                } else {
                    Text::translate(title_key, &[]).bold()
                };
                for (line_index, line) in lines.iter().enumerate() {
                    if line.is_empty() {
                        if *header {
                            after_gap = true;
                        }
                        text_y += 2.0;
                        continue;
                    }
                    let x = if *header {
                        cx - (HudBatch::text_width(atlas, line) / 2.0).floor()
                    } else {
                        rx + 102.0
                    };
                    // `PdpHeaderEntry`: the trial subtitle's 8x8
                    // `icon/trial_available` sits left of it.
                    if after_gap && *trial {
                        crate::ui::blit_sprite(
                            batch,
                            atlas,
                            "gui/sprites/icon/trial_available",
                            x - 12.0,
                            text_y + 1.0,
                            8.0,
                            8.0,
                            u32::MAX,
                        );
                    }
                    after_gap = false;
                    if line_index < *title_lines {
                        batch.text_styled(atlas, &heading, x, text_y, u32::MAX, true);
                    } else {
                        batch.text(atlas, line, x, text_y, u32::MAX, true);
                    }
                    text_y += 9.0;
                }
            }
            y += height;
        }
        *row_rects.borrow_mut() = rects;
        // `ObjectSelectionList.updateWidgetNarration`: the list's position, then the
        // hovered row's or the selected one (`narrator.select` of its lines).
        crate::widgets::narratable(|| {
            use crate::widgets::{ListKind, Narratable, Row};
            let narrate = |row: usize| Row::new(row, pdp_row_narration(row, *trial));
            Narratable::list(
                ListKind::Object,
                rows.len(),
                hovered_row.map(narrate),
                self.pdp_row.map(narrate),
                [rx, top, PDP_ROW_WIDTH, bottom - top],
            )
            .focused(list_focused)
            .key(crate::widgets::key_of(&"realms/pdp"))
        });
        batch.clip_since(first, rx, top, rx + PDP_ROW_WIDTH, bottom);
    }

    pub(super) fn draw_templates(&self, batch: &mut HudBatch, frame: Frame<'_>) {
        let SubScreen::TemplateList {
            group,
            templates,
            selected,
            scroll,
            job,
            select,
            icons,
            error,
            ..
        } = &self.subscreen
        else {
            return;
        };
        let Frame {
            atlas,
            cursor,
            w,
            h,
            cx,
            list_focused,
            ..
        } = frame;
        let t = crate::lang::get;
        if let Some(task) = select {
            // `RealmsLongRunningMcoTaskScreen` replaced the list while the switch
            // runs: its logo, the task's title and grey dots, and Cancel.
            let top = task_stack_top((w, h));
            realms_logo(batch, atlas, cx, top);
            let title = task.title.lock().expect("a task title").clone();
            centered(batch, atlas, &title, cx, top + 46.0, u32::MAX);
            centered(batch, atlas, loading_dots(), cx, top + 61.0, 0xFF80_8080);
        } else {
            let title = group.map_or("mco.template.title.minigame", TemplateGroup::title);
            centered(batch, atlas, &t(title), cx, 12.0, u32::MAX);
            // `init`: header height 33 + 13 per subtitle line (the minigame list
            // has two); the list starts at the header's height.
            let top = if group.is_none() { 59.0 } else { 33.0 };
            if group.is_none() {
                // `mco.minigame.world.info.line1`/`line2`: the switch's two
                // warnings, grey (-4539718), 13 apart.
                for (i, key) in [
                    "mco.minigame.world.info.line1",
                    "mco.minigame.world.info.line2",
                ]
                .iter()
                .enumerate()
                {
                    centered(
                        batch,
                        atlas,
                        &t(key),
                        cx,
                        25.0 + i as f32 * 13.0,
                        0xFFBA_BABA,
                    );
                }
            }
            let bottom = h - 33.0;
            draw_list_panel(batch, atlas, w, top, bottom);
            let rx = ((w - ROW_WIDTH) / 2.0).floor();
            let content = templates.len() as f32 * TEMPLATE_ROW;
            let mut icons = icons.borrow_mut();
            icons.clear();
            let first = batch.vertices.len();
            for (i, template) in templates.iter().enumerate() {
                let y = top + 2.0 + i as f32 * TEMPLATE_ROW - scroll.amount;
                if y + TEMPLATE_ROW <= top || y >= bottom {
                    continue;
                }
                if *selected == Some(i) {
                    // `AbstractSelectionList.extractSelection`: the whole entry,
                    // white while the list is focused.
                    batch.fill(
                        atlas,
                        rx,
                        y,
                        ROW_WIDTH,
                        TEMPLATE_ROW,
                        if list_focused {
                            0xFFFF_FFFF
                        } else {
                            0xFF80_8080
                        },
                    );
                    batch.fill(
                        atlas,
                        rx + 1.0,
                        y + 1.0,
                        ROW_WIDTH - 2.0,
                        TEMPLATE_ROW - 2.0,
                        0xFF00_0000,
                    );
                }
                // `RealmsTextureManager.worldTemplate`: the service's base64 PNG,
                // decoded to a 64x64 icon slot and drawn 38x38 inside the frame.
                let pixels = template.image.as_ref().and_then(|image| {
                    let key = format!("{}:{}", template.id, image.len());
                    let mut cache = self.template_images.borrow_mut();
                    cache
                        .entry(key)
                        .or_insert_with(|| template_image(image))
                        .clone()
                });
                let picture = pixels
                    .as_deref()
                    .and_then(|rgba| icon_sprite(batch, atlas, i, rgba));
                match picture {
                    Some(sprite) => {
                        batch.sprite_scaled(
                            atlas,
                            &sprite,
                            rx + 3.0,
                            y + 4.0,
                            38.0,
                            38.0,
                            u32::MAX,
                        );
                    }
                    None => {
                        batch.fill(atlas, rx + 3.0, y + 4.0, 38.0, 38.0, 0xFF20_2020);
                    }
                }
                crate::ui::blit_sprite(
                    batch,
                    atlas,
                    "gui/sprites/widget/slot_frame",
                    rx + 2.0,
                    y + 3.0,
                    40.0,
                    40.0,
                    u32::MAX,
                );
                batch.text(atlas, &template.name, rx + 67.0, y + 7.0, u32::MAX, true);
                let version = HudBatch::text_width(atlas, &template.version);
                batch.text(
                    atlas,
                    &template.version,
                    rx + 298.0 - version - 5.0,
                    y + 7.0,
                    GREY,
                    true,
                );
                // `Entry`: the website and trailer buttons, left of the version.
                for (trailer, offset) in [(false, 10.0), (true, 15.0 + 15.0)] {
                    let present = if trailer {
                        template.trailer.is_some()
                    } else {
                        template.link.is_some()
                    };
                    if !present {
                        continue;
                    }
                    // `Entry.extractContent`: `setPosition(..., getContentY())`.
                    let (x, icon_y) = (rx + 298.0 - version - 15.0 - offset, y + 2.0);
                    let hovered = crate::ui::hovered(cursor, x, icon_y, 15.0, 15.0);
                    let sprite = match (trailer, hovered) {
                        (false, false) => "gui/sprites/icon/link",
                        (false, true) => "gui/sprites/icon/link_highlighted",
                        (true, false) => "gui/sprites/icon/video_link",
                        (true, true) => "gui/sprites/icon/video_link_highlighted",
                    };
                    crate::ui::blit_sprite(batch, atlas, sprite, x, icon_y, 15.0, 15.0, u32::MAX);
                    icons.push((i, [x, icon_y, 15.0, 15.0], trailer));
                }
                batch.text(atlas, &template.author, rx + 67.0, y + 21.0, GREY, true);
                if !template.recommended_players.is_empty() {
                    batch.text(
                        atlas,
                        &template.recommended_players,
                        rx + 67.0,
                        y + 35.0,
                        0xFF80_8080,
                        true,
                    );
                }
            }
            batch.clip_since(first, 0.0, top, w, bottom);
            crate::ui::scrollbar(
                batch,
                atlas,
                rx + ROW_WIDTH + 8.0,
                top,
                bottom,
                content,
                scroll.amount,
            );
            if templates.is_empty() {
                if error.is_some() {
                    // `RealmsSelectWorldTemplateScreen`: a failed fetch says so with
                    // `mco.template.select.failure`, not the error's text.
                    frame.label(batch, "mco.template.select.failure", top + 10.0);
                } else if job.is_some() {
                    centered(batch, atlas, loading_dots(), cx, top + 10.0, GREY);
                } else {
                    // `RealmsSelectWorldTemplateScreen` asks
                    // `I18n.get("mco.template.select.none", "%link")` and decomposes
                    // the result (`TextRenderingUtils.decompose`): only the line with
                    // the `%s` argument carries the link (the raw translation has
                    // `%s`, not `%link`), in -13408581 (0xFF3366BB), the rest white,
                    // each line centred; hovering the link shows its URL.
                    let lines = template_none_lines(
                        &t("mco.template.select.none"),
                        &t("mco.template.select.none.linkTitle"),
                    );
                    let mut link_rect = [0.0; 4];
                    for (i, (before, link, after)) in lines.iter().enumerate() {
                        let y = 92.0 + i as f32 * 13.0;
                        let width = HudBatch::text_width(atlas, before)
                            + link
                                .as_deref()
                                .map_or(0.0, |link| HudBatch::text_width(atlas, link))
                            + HudBatch::text_width(atlas, after);
                        let mut x = cx - (width / 2.0).floor();
                        batch.text(atlas, before, x, y, u32::MAX, true);
                        x += HudBatch::text_width(atlas, before);
                        if let Some(link) = link {
                            batch.text(atlas, link, x, y, 0xFF33_66BB, true);
                            let link_w = HudBatch::text_width(atlas, link);
                            if crate::ui::hovered(cursor, x, y - 3.0, link_w, 11.0) {
                                crate::ui::tooltip(
                                    batch,
                                    atlas,
                                    &[Text::literal(REALMS_CONTENT_CREATION)],
                                    cursor,
                                );
                                link_rect = [x, y - 3.0, link_w, 11.0];
                            }
                            x += link_w;
                        }
                        batch.text(atlas, after, x, y, u32::MAX, true);
                    }
                    self.template_link_rect.set(link_rect);
                }
            }
        }
    }
}
