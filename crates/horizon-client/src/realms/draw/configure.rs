use super::*;

impl Screen {
    pub(super) fn draw_configure(
        &self,
        batch: &mut HudBatch,
        frame: Frame<'_>,
        caret: &mut crate::ui::Caret,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        let SubScreen::Configure {
            server,
            tab,
            subscription,
            detail,
            settings,
            tier,
            regions,
            saving,
            deleting,
            error,
            job,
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
            focused_at,
        } = frame;
        let t = crate::lang::get;
        // `RealmsConfigureWorldScreen`: the tab bar over `gui/tab_header_background`,
        // the header separators either side of it, and the footer's separator.
        crate::ui::tiled(
            batch,
            atlas,
            "gui/tab_header_background",
            0.0,
            0.0,
            w,
            TAB_HEIGHT,
            16.0,
            u32::MAX,
        );
        phases(crate::screen_draw::RenderPhase::Background, batch);
        let (bar_x, tab_w) = tab_geometry(w);
        let now = crate::hud_overlays::now_ms();
        for (i, which) in ConfigureTab::ALL.iter().enumerate() {
            let x = bar_x + i as f32 * tab_w;
            let selected = which == tab;
            let hover = crate::ui::hovered(cursor, x, 0.0, tab_w, TAB_HEIGHT);
            // Painted by hand: the bumpers look for these.
            crate::widgets::target_as(
                [x, 0.0, tab_w, TAB_HEIGHT],
                crate::widgets::Kind::Tab(selected),
            );
            let sprite = match (selected, hover) {
                (true, true) => "gui/sprites/widget/tab_selected_highlighted",
                (true, false) => "gui/sprites/widget/tab_selected",
                (false, true) => "gui/sprites/widget/tab_highlighted",
                (false, false) => "gui/sprites/widget/tab",
            };
            crate::ui::nine_slice(batch, atlas, sprite, x, 0.0, tab_w, TAB_HEIGHT, u32::MAX);
            if selected {
                crate::ui::menu_background(batch, atlas, x + 2.0, 2.0, tab_w - 4.0, 22.0, false);
                // The underline is the label's width, at most tabWidth - 4,
                // centred in the tab.
                let label_w = HudBatch::text_width(atlas, &t(which.title())).min(tab_w - 4.0);
                batch.fill(
                    atlas,
                    x + ((tab_w - label_w) / 2.0).floor(),
                    22.0,
                    label_w,
                    1.0,
                    u32::MAX,
                );
            }
            crate::ui::menu_tab_label(
                batch,
                atlas,
                &Text::translate(which.title(), &[]),
                (x, 0.0, tab_w, TAB_HEIGHT),
                selected,
                which.enabled(server.expired),
                now,
            );
            // `setTabTooltip(3, mco.configure.world.settings.expired)` is drawn by
            // `draw_tooltip`, after every widget and the scrollbar.
        }
        for (left, width) in [(0.0, bar_x), (bar_x + 4.0 * tab_w, w - bar_x - 4.0 * tab_w)] {
            crate::ui::tiled_sized(
                batch,
                atlas,
                "gui/header_separator",
                left,
                TAB_HEIGHT - 2.0,
                width,
                2.0,
                [32.0, 2.0],
                u32::MAX,
            );
        }
        crate::ui::tiled_sized(
            batch,
            atlas,
            "gui/footer_separator",
            0.0,
            h - 35.0,
            w,
            2.0,
            [32.0, 2.0],
            u32::MAX,
        );
        match tab {
            ConfigureTab::Subscription => match subscription {
                Some(Ok(sub)) => {
                    // `RealmsSubscriptionTab`: one 200-wide column of 9-tall rows,
                    // `rowSpacing(6)` and a 2-tall spacer before each button, in
                    // `GridLayoutTab`'s 1/6 alignment. Row tops: start 0, date 15,
                    // days label 38, days 53, extend 76, delete 110, info 144.
                    let info_lines = wrap_lines(
                        &t("mco.configure.world.subscription.recurring.info"),
                        atlas,
                        192.0,
                    );
                    let info_h = info_lines.len() as f32 * 9.0 + 8.0;
                    let rows_h = 144.0 + info_h;
                    let y0 = settings_column_top(h, rows_h);
                    subscription_label(
                        batch,
                        atlas,
                        cx - 100.0,
                        y0,
                        &t("mco.configure.world.subscription.start"),
                        u32::MAX,
                    );
                    subscription_label(
                        batch,
                        atlas,
                        cx - 100.0,
                        y0 + 15.0,
                        &start_date_text(sub.start_date),
                        GREY,
                    );
                    let days_label = if sub.kind == "RECURRING" {
                        t("mco.configure.world.subscription.recurring.daysleft")
                    } else {
                        t("mco.configure.world.subscription.timeleft")
                    };
                    subscription_label(batch, atlas, cx - 100.0, y0 + 38.0, &days_label, u32::MAX);
                    subscription_label(
                        batch,
                        atlas,
                        cx - 100.0,
                        y0 + 53.0,
                        &days_left_text(sub.days_left, server.expired),
                        GREY,
                    );
                    // `updateData`: the recurring info is plain white, inside its
                    // `FocusableTextWidget` — backgroundFill ALWAYS (black, 4
                    // around the text) with the 1px border it always shows
                    // (grey until focused, which this screen never is). The text
                    // is left-aligned (`setCentered(false)`).
                    let panel = (cx - 100.0, y0 + 144.0, 200.0, info_h);
                    batch.fill(
                        atlas,
                        panel.0 + 1.0,
                        panel.1,
                        panel.2 - 1.0,
                        panel.3,
                        0xFF00_0000,
                    );
                    batch.fill(atlas, panel.0, panel.1, panel.2, 1.0, GREY);
                    batch.fill(atlas, panel.0, panel.1 + panel.3 - 1.0, panel.2, 1.0, GREY);
                    batch.fill(atlas, panel.0, panel.1, 1.0, panel.3, GREY);
                    batch.fill(atlas, panel.0 + panel.2 - 1.0, panel.1, 1.0, panel.3, GREY);
                    for (i, line) in info_lines.iter().enumerate() {
                        subscription_label(
                            batch,
                            atlas,
                            cx - 96.0,
                            y0 + 148.0 + i as f32 * 9.0,
                            line,
                            u32::MAX,
                        );
                    }
                    self.subscription_buttons.set((y0 + 76.0, y0 + 110.0));
                }
                Some(Err(e)) => {
                    for (i, line) in wrap_lines(&e.text(), atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, 60.0 + i as f32 * 10.0, RED);
                    }
                }
                None => frame.label(batch, "mco.configure.world.loading", 60.0),
            },
            ConfigureTab::Worlds => match detail {
                Some(Ok(detail)) => {
                    // `RealmsWorldsTab`: four 80/50 square slots 16 apart, the
                    // active one 80 (slot 4 on a minigame Realm), bottom-aligned.
                    let x0 = ((w - 278.0) / 2.0).floor();
                    let y0 = 24.0 + ((h - 57.0 - 176.0) / 6.0).trunc();
                    let big = if detail.world_type == "MINIGAME" {
                        4
                    } else {
                        detail.active_slot
                    };
                    let mut x = x0;
                    for slot in 1..=4 {
                        let active = slot == big;
                        let size = if active { 80.0 } else { 50.0 };
                        let y = if active { y0 } else { y0 + 30.0 };
                        let entry = detail.slots.get(&slot);
                        // `RealmsWorldSlotButton.State`: slot 4 is the minigame —
                        // its emptiness and image come from `minigameId`/
                        // `minigameImage`, and it is never hardcore.
                        let (empty, hardcore) = if slot == 4 {
                            (server.minigame_id.is_none_or(|id| id == -1), false)
                        } else {
                            (
                                entry.is_none_or(|slot| slot.options.empty),
                                entry.is_some_and(|slot| slot.is_hardcore()),
                            )
                        };
                        // `RealmsWorldSlotButton.State`'s picture: the minigame's
                        // image or `isles.png`, the empty frame, the slot's own
                        // template image, or the slot's panorama (the atlas keeps
                        // the four slot pictures at full size).
                        let image = if slot == 4 {
                            server.minigame_image.as_deref()
                        } else {
                            entry.and_then(|entry| {
                                (entry.options.template_id != -1)
                                    .then_some(entry.options.template_image.as_deref())
                                    .flatten()
                            })
                        };
                        let tint = if active { u32::MAX } else { 0xFF8E_8E8E };
                        match slot_picture(slot, empty, image) {
                            SlotPicture::Empty => crate::ui::blit_sprite(
                                batch,
                                atlas,
                                "gui/realms/empty_frame",
                                x + 1.0,
                                y + 1.0,
                                size - 2.0,
                                size - 2.0,
                                tint,
                            ),
                            SlotPicture::Image(encoded) => {
                                let key = format!("slot-{slot}-{}", encoded_key(encoded));
                                let pixels = {
                                    let mut cache = self.template_images.borrow_mut();
                                    cache
                                        .entry(key)
                                        .or_insert_with(|| template_image(encoded))
                                        .clone()
                                };
                                if let Some(sprite) = pixels.as_deref().and_then(|rgba| {
                                    icon_sprite(batch, atlas, slot as usize - 1, rgba)
                                }) {
                                    batch.sprite_scaled(
                                        atlas,
                                        &sprite,
                                        x + 1.0,
                                        y + 1.0,
                                        size - 2.0,
                                        size - 2.0,
                                        tint,
                                    );
                                }
                            }
                            SlotPicture::Preset => batch.picture(
                                atlas,
                                "gui/presets/isles",
                                x + 1.0,
                                y + 1.0,
                                size - 2.0,
                                size - 2.0,
                                tint,
                            ),
                            SlotPicture::Panorama(panorama) => batch.picture(
                                atlas,
                                &format!("gui/title/background/{panorama}"),
                                x + 1.0,
                                y + 1.0,
                                size - 2.0,
                                size - 2.0,
                                tint,
                            ),
                        }
                        // `RealmsWorldSlotButton.extractContents`: a switchable slot
                        // shows the white frame while hovered, the active one its
                        // 0.8 grey, the rest 0.56 grey.
                        let switchable = !active && !(server.expired && empty);
                        let frame = if switchable && crate::ui::hovered(cursor, x, y, size, size) {
                            u32::MAX
                        } else if active {
                            0xFFCC_CCCC
                        } else {
                            0xFF8E_8E8E
                        };
                        crate::ui::blit_sprite(
                            batch,
                            atlas,
                            "gui/sprites/widget/slot_frame",
                            x,
                            y,
                            size,
                            size,
                            frame,
                        );
                        // `RealmsWorldSlotButton.extractContents`: the hardcore
                        // heart 9x8 at x + 3, y + 4.
                        if hardcore
                            && atlas
                                .sprites
                                .contains_key("gui/sprites/hud/heart/hardcore_full")
                        {
                            crate::ui::blit_sprite(
                                batch,
                                atlas,
                                "gui/sprites/hud/heart/hardcore_full",
                                x + 3.0,
                                y + 4.0,
                                9.0,
                                8.0,
                                u32::MAX,
                            );
                        }
                        let name = if slot == 4 {
                            t("mco.worldSlot.minigame")
                        } else {
                            entry
                                .map(|entry| slot_name(&entry.options, slot))
                                .unwrap_or_else(|| t("mco.configure.world.slot.empty"))
                        };
                        // `slotNameWidget.setMaxWidth(width - (active ? 2 : 0))`:
                        // a long name never leaves its frame.
                        let name = clamp_text(atlas, &name, size - if active { 2.0 } else { 0.0 });
                        let tw = HudBatch::text_width(atlas, &name);
                        batch.text(
                            atlas,
                            &name,
                            x + ((size - tw) / 2.0).floor(),
                            y + size - 14.0,
                            u32::MAX,
                            true,
                        );
                        if active
                            && let Some(entry) = entry
                            && !entry.options.version.is_empty()
                        {
                            let version = &entry.options.version;
                            // `RealmsMainScreen.getVersionComponent`: grey when
                            // COMPATIBLE, -2142128 otherwise.
                            let color = if entry.options.compatibility == "COMPATIBLE" {
                                GREY
                            } else {
                                0xFF50_50DF
                            };
                            let vw = HudBatch::text_width(atlas, version);
                            batch.text(
                                atlas,
                                version,
                                x + ((size - vw) / 2.0).floor(),
                                y + size + 2.0,
                                color,
                                true,
                            );
                        }
                        x += size + 16.0;
                    }
                }
                Some(Err(e)) => {
                    for (i, line) in wrap_lines(&e.text(), atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, 60.0 + i as f32 * 10.0, RED);
                    }
                }
                None => frame.label(batch, "mco.configure.world.loading", 60.0),
            },
            ConfigureTab::Players if self.players_ready() => {
                self.draw_players(batch, atlas, cursor, (w, h), list_focused);
            }
            ConfigureTab::Players => match detail {
                Some(Err(e)) => {
                    for (i, line) in wrap_lines(&e.text(), atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, 60.0 + i as f32 * 10.0, RED);
                    }
                }
                None | Some(Ok(_)) => frame.label(batch, "mco.configure.world.loading", 60.0),
            },
            ConfigureTab::Settings => match settings {
                Some(draft) => {
                    // `RealmsSettingsTab`: its `GridLayout` pads every cell by 8,
                    // so the rows are 49 apart (the region cell 58), and the whole
                    // column is centred at 1/6 of the tab area's leftover height
                    // inside a `ScrollableLayout` that scrolls a short window.
                    let (rows, content_h) = settings_rows(matches!(tier, Some(Ok(_))));
                    let top = settings_column_top(h, content_h);
                    let view_top = 24.0;
                    let view_bottom = h - 33.0;
                    let max_scroll = (content_h - (view_bottom - view_top)).max(0.0);
                    let scroll = self.settings_scroll.amount.min(max_scroll);
                    let left = cx - 106.0;
                    let label_y = |row: usize| top + rows[row] + SETTINGS_CELL_PADDING - scroll;
                    let widget_y =
                        |row: usize| label_y(row) + SETTINGS_LABEL_HEIGHT + SETTINGS_LABEL_SPACING;
                    let first = batch.vertices.len();
                    // `isRealmNameValid`: an empty or space-padded name turns the
                    // field red and carries the validation tooltip.
                    let name_ok = realm_name_valid(&draft.name);
                    batch.text(
                        atlas,
                        &t("mco.configure.world.name"),
                        left,
                        label_y(0),
                        GREY,
                        true,
                    );
                    let name_rect = [left, widget_y(0), 212.0, 20.0];
                    let hovered = crate::ui::hovered(
                        cursor,
                        name_rect[0],
                        name_rect[1],
                        name_rect[2],
                        name_rect[3],
                    ) && (view_top..view_bottom).contains(&cursor.1);
                    caret.draw_color_hovered(
                        batch,
                        atlas,
                        (REALMS_SETTINGS_NAME, &draft.name, SETTINGS_FIELD_MAX_UNITS),
                        name_rect,
                        !draft.on_description,
                        focused_at,
                        if name_ok { 0xFFE0_E0E0 } else { 0xFFDF_5050 },
                        hovered,
                    );
                    // The validation tooltip is drawn by `draw_tooltip`, after
                    // every widget and the scrollbar.
                    batch.text(
                        atlas,
                        &t("mco.configure.world.description"),
                        left,
                        label_y(1),
                        GREY,
                        true,
                    );
                    let desc_rect = [left, widget_y(1), 212.0, 20.0];
                    let hovered = crate::ui::hovered(
                        cursor,
                        desc_rect[0],
                        desc_rect[1],
                        desc_rect[2],
                        desc_rect[3],
                    ) && (view_top..view_bottom).contains(&cursor.1);
                    caret.draw_hovered(
                        batch,
                        atlas,
                        (
                            REALMS_SETTINGS_DESC,
                            &draft.description,
                            SETTINGS_FIELD_MAX_UNITS,
                        ),
                        desc_rect,
                        draft.on_description,
                        focused_at,
                        hovered,
                    );
                    if let Some(Ok(config)) = tier.as_ref() {
                        // `createDistanceOption`: a slider over the range, its value
                        // as `options.chunks`, under its caption. The button's
                        // `cachedConstantTooltip` is drawn by `draw_tooltip`, after
                        // the scrollbar and every other widget.
                        for (row, range, picked, label_key) in [
                            (
                                2,
                                config.render_distance.as_ref(),
                                draft.render_distance,
                                "mco.configure.world.renderDistance",
                            ),
                            (
                                3,
                                config.sim_distance.as_ref(),
                                draft.simulation_distance,
                                "mco.configure.world.simulationDistance",
                            ),
                        ] {
                            let Some((range, picked)) = range.zip(picked) else {
                                continue;
                            };
                            let value =
                                (picked - range.min) as f32 / (range.max - range.min) as f32;
                            // `CommonLayouts.labeledElement`: the caption above, the
                            // button showing the value alone (`options.chunks`).
                            batch.text(atlas, &t(label_key), left, label_y(row), GREY, true);
                            let text = crate::lang::tr(
                                "options.chunks",
                                &[&picked as &dyn std::fmt::Display],
                            );
                            let y = widget_y(row);
                            let hover = crate::ui::hovered(cursor, left, y, 212.0, 20.0);
                            crate::ui::slider(
                                batch,
                                atlas,
                                left,
                                y,
                                212.0,
                                &Text::literal(&text),
                                value.clamp(0.0, 1.0),
                                hover,
                                saving.is_none(),
                                false,
                            );
                        }
                    }
                    // `getTranslatableFromPreference`: the chosen region (or the
                    // automatic mode) in grey; a manual choice shows its
                    // `ServiceQuality` icon 10x8 at the line's end (`202` into the
                    // 212-wide cell) and only then.
                    batch.text(
                        atlas,
                        &t("mco.configure.world.region_preference"),
                        left,
                        label_y(4),
                        GREY,
                        true,
                    );
                    let current = preference_label(draft.preference, draft.region.as_deref());
                    let line_y = widget_y(4);
                    batch.text(atlas, &current, left, line_y, GREY, true);
                    if draft.preference == client::MANUAL {
                        let quality = regions
                            .as_ref()
                            .and_then(|answer| answer.as_ref().ok())
                            .and_then(|list| {
                                list.iter().find(|region| {
                                    draft.region.as_deref() == Some(region.region.as_str())
                                })
                            })
                            .map_or(5, |region| region.service_quality);
                        let icon = match quality {
                            1 => "gui/sprites/icon/ping_5",
                            2 => "gui/sprites/icon/ping_4",
                            3 => "gui/sprites/icon/ping_3",
                            4 => "gui/sprites/icon/ping_2",
                            _ => "gui/sprites/icon/ping_unknown",
                        };
                        crate::ui::blit_sprite(
                            batch,
                            atlas,
                            icon,
                            left + 202.0,
                            line_y,
                            10.0,
                            8.0,
                            u32::MAX,
                        );
                    }
                    if saving.is_some() {
                        frame.label(batch, "mco.configure.world.loading", view_bottom - 12.0);
                    }
                    batch.clip_since(first, 0.0, view_top, w, view_bottom);
                    // `ScrollableLayout`'s scrollbar sits 4 past the 212-wide
                    // content (the container reserves 4 + a 6-wide bar).
                    if content_h > view_bottom - view_top {
                        crate::ui::scrollbar(
                            batch,
                            atlas,
                            left + 224.0,
                            view_top,
                            view_bottom,
                            content_h,
                            scroll,
                        );
                    }
                }
                None => frame.label(batch, "mco.configure.world.loading", 60.0),
            },
        }
        let status = if job.is_some() {
            Some((
                t(if server.is_open() {
                    "mco.configure.world.closing"
                } else {
                    "mco.configure.world.opening"
                }),
                u32::MAX,
            ))
        } else if deleting.is_some() {
            Some((t("mco.configure.world.buttons.delete"), u32::MAX))
        } else {
            error.clone().map(|e| (e, RED))
        };
        if let Some((text, color)) = status {
            for (i, line) in wrap_lines(&text, atlas, w - 40.0).iter().enumerate() {
                centered(batch, atlas, line, cx, h - 60.0 + i as f32 * 10.0, color);
            }
        }
    }
}
