use super::*;

mod catalog;
mod configure;
mod popup;

struct Frame<'a> {
    atlas: &'a HudAtlas,
    cursor: (f32, f32),
    focused_at: Instant,
    list_focused: bool,
    w: f32,
    h: f32,
    cx: f32,
}

impl Frame<'_> {
    pub(super) fn label(&self, batch: &mut HudBatch, key: &str, y: f32) {
        centered(
            batch,
            self.atlas,
            &crate::lang::get(key),
            self.cx,
            y,
            u32::MAX,
        );
    }
}

impl Screen {
    pub fn draw(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        caret: &mut crate::ui::Caret,
        focused_at: Instant,
        cursor: (f32, f32),
        w: f32,
        h: f32,
        list_focused: bool,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        let (w, h) = (w.ceil(), h.ceil());
        let cx = (w / 2.0).floor();
        let mid = (h / 2.0).floor();
        let t = crate::lang::get;
        crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
        // Popup underlays and the configure tab strip are part of the active
        // screen's background; report only after their final background paint.
        match &self.subscreen {
            SubScreen::Configure { .. } => {}
            SubScreen::Popup(popup)
                if !matches!(popup, Popup::Uninvite { .. } | Popup::OpenLink { .. }) => {}
            SubScreen::Backups {
                restore_job,
                download_task,
                ..
            } if restore_job.is_some() || download_task.is_some() => {}
            _ => phases(crate::screen_draw::RenderPhase::Background, batch),
        }

        let frame = Frame {
            atlas,
            cursor,
            w,
            h,
            cx,
            list_focused,
            focused_at,
        };
        match &self.subscreen {
            SubScreen::JoinCode { code, error, job } => {
                // `AbstractRealmsCodeScreen`: the band over the default 33-tall header
                // and footer, with their separators. `RealmsJoinRealmWithCodeScreen`:
                // header title, the gray "Join Code" label, a 200-wide field, then the
                // Join Realm button 8 below it.
                draw_list_panel(batch, atlas, w, 33.0, h - 33.0);
                frame.label(batch, "mco.selectServer.joinCode.title", 12.0);
                let content_y = (h - 94.0).min(63.0);
                batch.text(
                    atlas,
                    &t("mco.selectServer.joinCode"),
                    cx - 100.0,
                    content_y,
                    GREY,
                    true,
                );
                let rect = [cx - 100.0, content_y + 13.0, 200.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                caret.draw_hovered(
                    batch,
                    atlas,
                    (REALMS_INVITE_CODE, code, 32),
                    rect,
                    true,
                    focused_at,
                    hovered,
                );
                // `EditBox.setHint` draws only while the box is not focused; this screen
                // focuses the box on open, so the hint never shows.
                if job.is_some() {
                    frame.label(
                        batch,
                        "mco.selectServer.joinCode.validating",
                        content_y + 69.0,
                    );
                } else if let Some(err) = error {
                    centered(batch, atlas, err, cx, content_y + 69.0, RED);
                }
            }
            SubScreen::PendingInvites {
                invites,
                scroll,
                selected: selected_row,
                ..
            } => {
                // `HeaderAndFooterLayout.addTitleHeader`: the title centred in the 33-tall
                // header, (33 - 9) / 2 = 12.
                frame.label(batch, "mco.invites.title", 12.0);
                // `PendingInvitationSelectionList` fills the contents: y 33 to h - 33,
                // its first entry at +2.
                let (top, bottom) = (33.0, h - 33.0);
                draw_list_panel(batch, atlas, w, top, bottom);
                match invites {
                    None => {}
                    // `extractRenderState`: once the answer is done, an empty list — a
                    // failed fetch included — shows the no-pending text.
                    Some(Err(_)) => {
                        frame.label(batch, "mco.invites.nopending", mid - 20.0);
                    }
                    Some(Ok(list)) if list.is_empty() => {
                        frame.label(batch, "mco.invites.nopending", mid - 20.0);
                    }
                    Some(Ok(list)) => {
                        // `PendingInvitationSelectionList`: 280-wide rows of 36.
                        let rx = ((w - 280.0) / 2.0).floor();
                        let content = list.len() as f32 * ROW_HEIGHT;
                        let first = batch.vertices.len();
                        // `StringWidget.setMaxWidth(maxTextWidth)`: 280 - 32 - 32 - 42.
                        let max_text = 174.0;
                        for (i, invite) in list.iter().enumerate() {
                            let y = top + 2.0 + i as f32 * ROW_HEIGHT - scroll.amount;
                            if y + ROW_HEIGHT <= top || y >= bottom {
                                continue;
                            }
                            if *selected_row == Some(i) {
                                // `AbstractSelectionList.extractSelection`: the entry's
                                // 280x36 rect, white while the list is focused.
                                batch.fill(
                                    atlas,
                                    rx,
                                    y,
                                    280.0,
                                    ROW_HEIGHT,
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
                                    278.0,
                                    ROW_HEIGHT - 2.0,
                                    0xFF00_0000,
                                );
                            }
                            // `Entry.extractContent`: the owner's 32px face at the content
                            // origin (`extractPlayerFace`), the text 40 in, at +3, +14
                            // and +26.
                            let face = self.face_sprite(
                                batch,
                                atlas,
                                invite.world_owner_uuid.as_deref(),
                                i,
                            );
                            batch.sprite_scaled(
                                atlas,
                                face.as_deref().unwrap_or("misc/unknown_server"),
                                rx + 2.0,
                                y + 2.0,
                                32.0,
                                32.0,
                                u32::MAX,
                            );
                            batch.text(
                                atlas,
                                &clamp_text(atlas, &invite.world_name, max_text),
                                rx + 40.0,
                                y + 3.0,
                                u32::MAX,
                                true,
                            );
                            batch.text(
                                atlas,
                                &clamp_text(atlas, &invite.world_owner_name, max_text),
                                rx + 40.0,
                                y + 14.0,
                                GREY,
                                true,
                            );
                            // `RealmsUtil.convertToAgePresentationFromInstant`.
                            let age = age_text(crate::hud_overlays::now_ms() - invite.date);
                            batch.text(
                                atlas,
                                &clamp_text(atlas, &age, max_text),
                                rx + 40.0,
                                y + 26.0,
                                GREY,
                                true,
                            );
                        }
                        batch.clip_since(first, 0.0, top, w, bottom);
                        crate::ui::scrollbar(
                            batch,
                            atlas,
                            rx + 280.0 + 8.0,
                            top,
                            bottom,
                            content,
                            scroll.amount,
                        );
                    }
                }
            }
            SubScreen::Backups {
                server,
                backups,
                restore_job,
                download_task,
                selected,
                scroll,
                ..
            } => {
                // `RestoreTask`/`DownloadTask` runs under `RealmsLongRunningMcoTaskScreen`,
                // which *replaces* the backup screen: only the logo, the task's title and
                // the dots show. Nothing of the list may leak through behind them.
                if restore_job.is_some() || download_task.is_some() {
                    crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                    phases(crate::screen_draw::RenderPhase::Background, batch);
                    let top = task_stack_top((w, h));
                    realms_logo(batch, atlas, cx, top);
                    let title = if download_task.is_some() {
                        t("mco.download.preparing")
                    } else {
                        t("mco.backup.restoring")
                    };
                    centered(batch, atlas, &title, cx, top + 46.0, u32::MAX);
                    centered(batch, atlas, loading_dots(), cx, top + 61.0, 0xFF80_8080);
                    return;
                }
                // `RealmsBackupScreen`: a 33-tall title header, a 36-tall row per backup
                // (content from 33 to h-33), and the two footer buttons.
                frame.label(batch, "mco.configure.world.backup", 12.0);
                let (top, bottom) = (33.0, h - 33.0);
                draw_list_panel(batch, atlas, w, top, bottom);
                match backups {
                    Some(Ok(list)) if list.is_empty() => {
                        // `noBackups`: centred in the list, white.
                        frame.label(
                            batch,
                            "mco.backup.nobackups",
                            top + (bottom - top) / 2.0 - 4.0,
                        );
                    }
                    Some(Ok(list)) => {
                        let changes = backup_changes(list);
                        let rx = ((w - ROW_WIDTH) / 2.0).floor();
                        let content = list.len() as f32 * ROW_HEIGHT;
                        let changes_label = t("mco.backup.changes.tooltip");
                        let restore_label = t("mco.backup.button.restore");
                        let changes_w = 8.0 + HudBatch::text_width(atlas, &changes_label);
                        // Vanilla measures the Restore button with the changes label's
                        // width too (`8 + font.width(HAS_CHANGES_TOOLTIP)`).
                        let restore_w = changes_w;
                        let first = batch.vertices.len();
                        let mut rects = Vec::new();
                        for (i, backup) in list.iter().enumerate() {
                            let y = top + 2.0 + i as f32 * ROW_HEIGHT - scroll.amount;
                            if y + ROW_HEIGHT <= top || y >= bottom {
                                continue;
                            }
                            if *selected == Some(i) {
                                batch.fill(
                                    atlas,
                                    rx,
                                    y,
                                    ROW_WIDTH,
                                    ROW_HEIGHT,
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
                                    ROW_HEIGHT - 2.0,
                                    0xFF00_0000,
                                );
                            }
                            // `Entry.extractContent`: the age line 7 under the row top in
                            // -8388737 for an uploaded version, then the short date in
                            // -11776948 13 lower.
                            let age = age_presentation(backup.last_modified);
                            let line = crate::lang::tr(
                                "mco.backup.entry",
                                &[&age as &dyn std::fmt::Display],
                            );
                            batch.text(
                                atlas,
                                &line,
                                rx + 2.0,
                                y + 7.0,
                                if changes[i].contains_key("uploaded") {
                                    0xFF7F_FF7F
                                } else {
                                    u32::MAX
                                },
                                true,
                            );
                            batch.text(
                                atlas,
                                &short_date_text(backup.last_modified),
                                rx + 2.0,
                                y + 20.0,
                                0xFF4C_4C4C,
                                true,
                            );
                            // The Restore button is rightmost, the Changes one 8 left of
                            // it (`iconXOffset` chains them from contentRight).
                            let mut right = rx + ROW_WIDTH - 2.0;
                            let mut row_rects = Vec::new();
                            // A row's ids are 210 + 2i and 211 + 2i, so 23 rows fit a u8.
                            if i <= 22 {
                                if !server.expired {
                                    let x = right - restore_w - 8.0;
                                    row_rects
                                        .push(([x, y + 8.0, restore_w, 20.0], 211 + 2 * i as u8));
                                    right = x - 8.0;
                                }
                                if !changes[i].is_empty() {
                                    let x = right - changes_w - 8.0;
                                    row_rects
                                        .push(([x, y + 8.0, changes_w, 20.0], 210 + 2 * i as u8));
                                }
                            }
                            for ([bx, by, bw, _], id) in &row_rects {
                                let label = if *id % 2 == 0 {
                                    &changes_label
                                } else {
                                    &restore_label
                                };
                                let hovered = crate::ui::hovered(cursor, *bx, *by, *bw, 20.0);
                                crate::ui::button(
                                    batch,
                                    atlas,
                                    *bx,
                                    *by,
                                    *bw,
                                    20.0,
                                    &Text::literal(label),
                                    true,
                                    hovered,
                                );
                            }
                            rects.extend(row_rects);
                        }
                        *self.backup_row_buttons.borrow_mut() = rects;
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
                    }
                    // `fetchRealmsBackups` only logs a failure: the list stays empty.
                    Some(Err(_)) => {}
                    None => frame.label(batch, "mco.configure.world.loading", 60.0),
                }
            }
            SubScreen::DownloadLatest {
                progress,
                job,
                error,
                done,
                started,
                speed,
                world_name,
                ..
            } => {
                // `RealmsDownloadLatestWorldScreen.extractRenderState`: the title at 20,
                // the status at 50 with its dots, the 200-wide bar at 80-95 with the
                // percentage inside and the speed to its right, the failure at 110 in red.
                frame.label(batch, "mco.download.title", 20.0);
                let status = match error {
                    Some(_) => t("mco.download.failed"),
                    None if *done => t("mco.download.done"),
                    None if progress.is_extracting() => t("mco.download.extracting"),
                    None if job.is_some() => {
                        crate::lang::tr("mco.download.downloading", &[&world_name])
                    }
                    None => t("mco.download.preparing"),
                };
                centered(batch, atlas, &status, cx, 50.0, u32::MAX);
                if !*done && error.is_none() {
                    // `extractDots`: one dot step a tick count's ten (half a second).
                    let dots = ["", ".", ". .", ". . ."];
                    let index = (started.elapsed().as_millis() / 500) as usize % dots.len();
                    let width = HudBatch::text_width(atlas, &status);
                    batch.text(
                        atlas,
                        dots[index],
                        cx + width / 2.0 + 5.0,
                        50.0,
                        u32::MAX,
                        true,
                    );
                }
                // `if (downloadStatus.bytesWritten != 0 && !cancelled)`.
                if progress.written() != 0 && !progress.is_cancelled() {
                    let percent = transfer_bar(
                        batch,
                        atlas,
                        w,
                        cx,
                        progress.percentage(),
                        "mco.download.percent",
                    );
                    // `extractDownloadSpeed`: a sample every 20 ticks (a second), drawn
                    // beside the percentage while it is not 0.
                    let (last_written, last_sample, last_rate) = speed.get();
                    let now = Instant::now();
                    let rate = if now.duration_since(last_sample) >= Duration::from_secs(1) {
                        let elapsed = now.duration_since(last_sample).as_millis().max(1) as u64;
                        let rate = 1000 * progress.written().saturating_sub(last_written) / elapsed;
                        speed.set((progress.written(), now, rate));
                        rate
                    } else {
                        last_rate
                    };
                    if rate > 0 {
                        let label = crate::lang::tr("mco.download.speed", &[&human_readable(rate)]);
                        transfer_speed(batch, atlas, cx, &percent, &label);
                    }
                }
                if error.is_some() {
                    centered(batch, atlas, &t("mco.download.failed"), cx, 110.0, RED);
                }
            }
            SubScreen::BackupInfo { backup, scroll, .. } => {
                // `RealmsBackupInfoScreen`: the changed metadata's key above its value,
                // 36-tall rows in the default 220-wide list, from 33 to h-33.
                frame.label(batch, "mco.backup.info.title", 12.0);
                let (top, bottom) = (33.0, h - 33.0);
                draw_list_panel(batch, atlas, w, top, bottom);
                let rx = ((w - 220.0) / 2.0).floor();
                let entries: Vec<(&String, &String)> = backup.change_list.iter().collect();
                let content = entries.len() as f32 * 36.0;
                let first = batch.vertices.len();
                for (i, (key, value)) in entries.iter().enumerate() {
                    let y = top + 2.0 + i as f32 * 36.0 - scroll.amount;
                    if y + 36.0 <= top || y >= bottom {
                        continue;
                    }
                    batch.text(
                        atlas,
                        &backup_info_key(key.as_str()),
                        rx + 2.0,
                        y + 2.0,
                        GREY,
                        true,
                    );
                    batch.text(
                        atlas,
                        &backup_info_value(key.as_str(), value.as_str()),
                        rx + 2.0,
                        y + 14.0,
                        u32::MAX,
                        true,
                    );
                }
                batch.clip_since(first, 0.0, top, w, bottom);
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    rx + 220.0 + 8.0,
                    top,
                    bottom,
                    content,
                    scroll.amount,
                );
            }
            SubScreen::Configure { .. } => self.draw_configure(batch, frame, caret, phases),
            SubScreen::RegionPreference {
                regions,
                selected,
                scroll,
                ..
            } => {
                // `RealmsPreferredRegionSelectionScreen`: the preference rows in the
                // 220-wide list (rows of 16 from y 40), then the MANUAL rows per region;
                // the text sits at (rowLeft + 7, rowTop + 4) with the region's
                // `ServiceQuality` icon 10x8 at rowLeft + 200.
                frame.label(batch, "mco.configure.world.region_preference.title", 12.0);
                // The list fills the contents (33..h-33), its first entry at +2.
                let top = 33.0;
                let bottom = h - 33.0;
                draw_list_panel(batch, atlas, w, top, bottom);
                let rows = region_rows(regions);
                let left = ((w - 220.0) / 2.0).floor();
                let content = rows.len() as f32 * 16.0;
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    left + 220.0 + 8.0,
                    top,
                    bottom,
                    content,
                    scroll.amount,
                );
                // `AbstractSelectionList` scissors its items to the list: a row that
                // pokes past either separator stays inside (`extractListItems`).
                let first = batch.vertices.len();
                for (i, (preference, region)) in rows.iter().enumerate() {
                    let y = top + 2.0 + i as f32 * 16.0 - scroll.amount;
                    if y + 16.0 <= top || y >= bottom {
                        continue;
                    }
                    let picked = selected
                        .as_ref()
                        .is_some_and(|(p, r)| p == preference && *r == *region);
                    let label = preference_label(*preference, region.as_deref());
                    if picked {
                        // `AbstractSelectionList.extractSelection`: the entry black, its
                        // outline white (the list is focused).
                        batch.fill(atlas, left, y, 220.0, 16.0, 0xFFFF_FFFF);
                        batch.fill(atlas, left + 1.0, y + 1.0, 218.0, 14.0, 0xFF00_0000);
                    }
                    batch.text(atlas, &label, left + 7.0, y + 4.0, u32::MAX, true);
                    // `Entry.extractContent`: the region's `ServiceQuality` icon, 10x8 at
                    // rowLeft + 200 (`ping_5` great to `ping_2` poor, `ping_unknown`).
                    if let Some(region) = region
                        && let Some(quality) = regions
                            .iter()
                            .find(|data| &data.region == region)
                            .map(|data| data.service_quality)
                    {
                        let icon = match quality {
                            1 => "gui/sprites/icon/ping_5",
                            2 => "gui/sprites/icon/ping_4",
                            3 => "gui/sprites/icon/ping_3",
                            4 => "gui/sprites/icon/ping_2",
                            _ => "gui/sprites/icon/ping_unknown",
                        };
                        if atlas.sprites.contains_key(icon) {
                            crate::ui::blit_sprite(
                                batch,
                                atlas,
                                icon,
                                left + 200.0,
                                y + 4.0,
                                10.0,
                                8.0,
                                u32::MAX,
                            );
                        }
                    }
                }
                batch.clip_since(first, left, top, left + 220.0, bottom);
            }
            SubScreen::SlotOptions {
                server,
                name,
                spawn_protection,
                error,
                ..
            } => {
                // `RealmsSlotOptionsScreen`: the title in the 33-tall header — 58 with the
                // world-type warning under it — then the content at header + 30: the
                // labelled 150-wide name field, the cycle-button row and the force/
                // spawn-protection row 28 lower, in two 150-wide columns.
                let warning = match server.world_type.as_str() {
                    "ADVENTUREMAP" => Some("mco.configure.world.edit.subscreen.adventuremap"),
                    "INSPIRATION" => Some("mco.configure.world.edit.subscreen.inspiration"),
                    "EXPERIENCE" => Some("mco.configure.world.edit.subscreen.experience"),
                    _ => None,
                };
                let header_h = if warning.is_some() { 58.0 } else { 33.0 };
                let content_top = header_h + 30.0;
                // With the warning the 26-tall header pair centres in 58: title 16,
                // warning 33; without it the title centres in 33 at 12.
                frame.label(
                    batch,
                    "mco.configure.world.buttons.options",
                    if warning.is_some() { 16.0 } else { 12.0 },
                );
                if let Some(key) = warning {
                    centered(batch, atlas, &t(key), cx, 33.0, RED);
                }
                // `CommonLayouts.labeledElement`: the label 4 over the field, 150 wide.
                batch.text(
                    atlas,
                    &t("mco.configure.world.edit.slot.name"),
                    cx - 75.0,
                    content_top,
                    u32::MAX,
                    true,
                );
                let rect = [cx - 75.0, content_top + 13.0, 150.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                caret.draw_hovered(
                    batch,
                    atlas,
                    (REALMS_SLOT_NAME, name, 32),
                    rect,
                    true,
                    focused_at,
                    hovered,
                );
                let off = *spawn_protection == 0;
                let label = crate::lang::tr(
                    "options.generic_value",
                    &[
                        &t("mco.configure.world.spawnProtection"),
                        &if off {
                            t("options.off")
                        } else {
                            spawn_protection.to_string()
                        },
                    ],
                );
                let value = *spawn_protection as f32 / 16.0;
                // `spawnProtectionButton.active`: a non-NORMAL worldType keeps it off;
                // hardcore does not (only the cycles and the force toggle).
                crate::ui::slider(
                    batch,
                    atlas,
                    cx + 4.0,
                    content_top + 69.0,
                    150.0,
                    &Text::literal(&label),
                    value,
                    crate::ui::hovered(cursor, cx + 4.0, content_top + 69.0, 150.0, 20.0),
                    server.world_type == "NORMAL",
                    false,
                );
                if let Some(e) = error {
                    for (i, line) in wrap_lines(e, atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, h - 56.0 + i as f32 * 10.0, RED);
                    }
                }
            }
            SubScreen::InviteCodes {
                codes,
                error,
                selected,
                ..
            } => {
                // `RealmsInviteCodesScreen`: the count in the title once fetched — the
                // title sits 8 down when the empty list's subtitle joins the header (the
                // header grows by the subtitle and centres the pair) — then a 28-high row
                // per code whose selection is `extractSelection`'s, or the loading dots
                // at the contents' top (63).
                let loaded = matches!(codes, Some(Ok(_)));
                let count = codes
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map_or(0, |list| list.len());
                let empty = loaded && count == 0;
                let subtitle_lines = if empty {
                    let subtitle = crate::lang::tr(
                        "mco.configure.world.invite_codes.subtitle",
                        &[&5usize as &dyn std::fmt::Display],
                    );
                    wrap_lines(&subtitle, atlas, 308.0)
                } else {
                    Vec::new()
                };
                let header_h = 33.0 + subtitle_lines.len() as f32 * 9.0;
                // `shouldRenderListBackgroundAndSeparators`: only while the list is still
                // null (the loading state); a loaded list draws no band or separators.
                if !loaded {
                    draw_list_panel(batch, atlas, w, header_h, h - 64.0);
                }
                let title = if loaded {
                    crate::lang::tr(
                        "mco.configure.world.invite_codes.title",
                        &[&count as &dyn std::fmt::Display, &5usize],
                    )
                } else {
                    t("mco.configure.world.buttons.invite_codes")
                };
                centered(
                    batch,
                    atlas,
                    &title,
                    cx,
                    if empty { 8.0 } else { 12.0 },
                    u32::MAX,
                );
                for (i, line) in subtitle_lines.iter().enumerate() {
                    centered(batch, atlas, line, cx, 25.0 + i as f32 * 9.0, GREY);
                }
                let top = header_h;
                let bottom = h - 64.0;
                match codes {
                    Some(Ok(list)) => {
                        let rx = ((w - 308.0) / 2.0).floor();
                        let content = list.len() as f32 * 28.0;
                        crate::ui::scrollbar(
                            batch,
                            atlas,
                            rx + 308.0 + 2.0,
                            top,
                            bottom,
                            content,
                            0.0,
                        );
                        for (i, code) in list.iter().enumerate() {
                            let y = top + 2.0 + i as f32 * 28.0;
                            if y + 28.0 > bottom {
                                break;
                            }
                            if *selected == Some(i) {
                                // `extractSelection`: the whole 308x28 entry, then its
                                // one-pixel black inner fill.
                                batch.fill(
                                    atlas,
                                    rx,
                                    y,
                                    308.0,
                                    28.0,
                                    if list_focused {
                                        0xFFFF_FFFF
                                    } else {
                                        0xFF80_8080
                                    },
                                );
                                batch.fill(atlas, rx + 1.0, y + 1.0, 306.0, 26.0, 0xFF00_0000);
                            }
                            // `Entry.extractContent`: the code alone, centred in its row.
                            batch.text(atlas, &code.code, rx + 10.0, y + 10.0, u32::MAX, true);
                        }
                    }
                    Some(Err(e)) => {
                        for (i, line) in wrap_lines(&e.text(), atlas, w - 40.0).iter().enumerate() {
                            centered(batch, atlas, line, cx, 63.0 + i as f32 * 10.0, RED);
                        }
                    }
                    // `init`'s LoadingDotsWidget: the message at the contents' top +2 and
                    // the grey dots at +17.
                    None => {
                        frame.label(batch, "mco.configure.world.invite_codes.loading", 65.0);
                        centered(batch, atlas, loading_dots(), cx, 80.0, 0xFF80_8080);
                    }
                }
                if let Some(e) = error {
                    for (i, line) in wrap_lines(e, atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, h - 76.0 + i as f32 * 10.0, RED);
                    }
                }
            }
            SubScreen::EditCode {
                code,
                active,
                expiration,
                job,
                error,
                ..
            } => {
                // `RealmsEditInviteCodeScreen`: the band over the default header and the
                // 64-tall footer, then the content stack at 63 — the code, its saved
                // expiration line 4 under it, the Active cycle button a row below that
                // and the 308-wide expiration slider under the top row.
                draw_list_panel(batch, atlas, w, 33.0, h - 64.0);
                frame.label(batch, "mco.configure.world.invite_codes.edit.title", 12.0);
                let left = cx - 154.0;
                batch.text(atlas, &code.code, left, 63.0, u32::MAX, true);
                // `getExpiresLabel`: the code's *stored* expiration date (or Never), not
                // the slider's current choice.
                let expires = crate::lang::tr(
                    "mco.configure.world.invite_codes.edit.expires",
                    &[&match code.expiration_date {
                        Some(date) => short_date_text(date),
                        None => t("mco.configure.world.invite_codes.expiration.never"),
                    } as &dyn std::fmt::Display],
                );
                batch.text(atlas, &expires, left, 76.0, GREY, true);
                // `ExpirationSlider.updateMessage`: `optionNameValue` of its caption and
                // the current choice.
                let value = *expiration as f32 / (EXPIRATIONS.len() - 1) as f32;
                let label = crate::lang::tr(
                    "options.generic_value",
                    &[
                        &t("mco.configure.world.invite_codes.edit.expiration_date")
                            as &dyn std::fmt::Display,
                        &t(EXPIRATIONS[*expiration].0) as &dyn std::fmt::Display,
                    ],
                );
                crate::ui::slider(
                    batch,
                    atlas,
                    left,
                    93.0,
                    308.0,
                    &Text::literal(&label),
                    value,
                    crate::ui::hovered(cursor, left, 93.0, 308.0, 20.0),
                    *active && job.is_none(),
                    false,
                );
                if let Some(e) = error {
                    for (i, line) in wrap_lines(e, atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, 121.0 + i as f32 * 10.0, RED);
                    }
                }
            }
            SubScreen::Invite {
                name, job, error, ..
            } => {
                // `RealmsInviteScreen`: the title, the name field and the message below
                // the Invite button.
                frame.label(batch, "mco.configure.world.buttons.invite", 12.0);
                // `RealmsInviteScreen.init`: contents at header + 30 = 63, the
                // labeledElement's label there and its 200x20 EditBox 13 below; the
                // Invite button 8 under the field (33 + 8).
                batch.text(
                    atlas,
                    &t("mco.configure.world.invite.profile.name"),
                    cx - 100.0,
                    63.0,
                    GREY,
                    true,
                );
                let rect = [cx - 100.0, 76.0, 200.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                caret.draw_hovered(
                    batch,
                    atlas,
                    (REALMS_PLAYER_NAME, name, 32),
                    rect,
                    true,
                    focused_at,
                    hovered,
                );
                // `showMessage`: the inviting text is grey (-6250336), an error red.
                let status = if job.is_some() {
                    Some((t("mco.configure.world.players.inviting"), 0xFFA0_A0A0))
                } else {
                    error.clone().map(|e| (e, RED))
                };
                if let Some((text, color)) = status {
                    // `inviteButton.getY() + height + 8`: 104 + 20 + 8.
                    for (i, line) in wrap_lines(&text, atlas, 200.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, 132.0 + i as f32 * 10.0, color);
                    }
                }
            }
            SubScreen::AddRealm { .. } => self.draw_add_realm(batch, frame),
            SubScreen::Popup(popup) => self.draw_popup(batch, frame, caret, phases, popup),
            SubScreen::Connecting { .. } => {
                // `GetServerDetailsTask` runs under `RealmsLongRunningMcoTaskScreen`: the
                // same 122-tall stack as every task, its title at +46, the grey dots at
                // +61 and Cancel at +102. A failure replaces the screen with
                // `RealmsGenericErrorScreen` (`LongRunningTask.error`), so no inline text.
                let top = task_stack_top((w, h));
                realms_logo(batch, atlas, cx, top);
                frame.label(batch, "mco.connect.connecting", top + 46.0);
                centered(batch, atlas, loading_dots(), cx, top + 61.0, 0xFF80_8080);
            }
            SubScreen::Error { title, detail, .. } => {
                // `RealmsGenericErrorScreen`: the title at 80, the detail from 100 in the
                // -2142128 red, wrapped at 3/4 of the screen, 9 apart.
                centered(batch, atlas, title, cx, 80.0, u32::MAX);
                for (i, line) in wrap_lines(detail, atlas, w * 3.0 / 4.0).iter().enumerate() {
                    centered(batch, atlas, line, cx, 100.0 + i as f32 * 9.0, 0xFF50_50DF);
                }
            }
            SubScreen::Terms { .. } => {
                // `RealmsTermsScreen.extractRenderState`: the title at 17, the page's
                // first sentence at (width/2 - 120, row(5)), the underlined link after it.
                frame.label(batch, "mco.terms.title", 17.0);
                let y = 105.0;
                let x = cx - 120.0;
                let first = t("mco.terms.sentence.1");
                batch.text(atlas, &first, x, y, u32::MAX, true);
                let first_width = HudBatch::text_width(atlas, &first);
                // `TERMS_LINK_TEXT`: a space, then the underlined second sentence.
                let link = format!(" {}", t("mco.terms.sentence.2"));
                let link_x = x + first_width;
                let x1 = cx - 121.0 + first_width;
                let x2 = x1 + HudBatch::text_width(atlas, &link) + 1.0;
                self.terms_link.set([x1, y, x2, y + 10.0]);
                let (mx, my) = cursor;
                let on_link = x1 <= mx && mx <= x2 && y <= my && my <= y + 10.0;
                let color = if on_link { 0xFF6C_71C4 } else { 0xFF33_66BB };
                batch.text_styled(
                    atlas,
                    &Text::literal(link).underlined(),
                    link_x,
                    y,
                    color,
                    true,
                );
            }
            SubScreen::ResetWorld {
                kind, reset, error, ..
            } => {
                if let Some(task) = reset {
                    // `RealmsLongRunningMcoTaskScreen`: the tasks' screen replaced this one —
                    // `realmsLogo`, then the `LoadingDotsWidget` (its message at widget +2,
                    // the grey dots at +17), then the Cancel 102 into the 122-tall stack.
                    let top = task_stack_top((w, h));
                    realms_logo(batch, atlas, cx, top);
                    let title = task.title.lock().expect("a task title").clone();
                    centered(batch, atlas, &title, cx, top + 46.0, u32::MAX);
                    centered(batch, atlas, loading_dots(), cx, top + 61.0, 0xFF80_8080);
                } else {
                    // `init`: the header's two 9-tall lines with 3 of padding, centred in
                    // the 33-tall frame — title 4, subtitle 19.
                    let (title, subtitle) = (kind.title(), kind.subtitle());
                    centered(batch, atlas, &t(title), cx, 4.0, u32::MAX);
                    centered(
                        batch,
                        atlas,
                        &t(subtitle.0),
                        cx,
                        19.0,
                        if subtitle.1 { RED } else { GREY },
                    );
                    if let Some(e) = error {
                        // The reset screen's own error line, under the tiles.
                        for (i, line) in wrap_lines(e, atlas, w - 40.0).iter().enumerate() {
                            centered(batch, atlas, line, cx, h - 56.0 + i as f32 * 10.0, RED);
                        }
                    }
                    // `RealmsResetWorldScreen.init`'s tiles: Generate New World, Upload, the
                    // four groups. Generate New World opens Create New World
                    // (`RealmsCreateWorldFlow.createWorld`) and uploads what it made.
                    let tiles = [
                        ("mco.reset.world.generate", "gui/realms/new_world"),
                        ("mco.upload.select.world.title", "gui/realms/upload"),
                        ("mco.reset.world.template", "gui/realms/survival_spawn"),
                        ("mco.reset.world.adventure", "gui/realms/adventure"),
                        ("mco.reset.world.experience", "gui/realms/experience"),
                        ("mco.reset.world.inspiration", "gui/realms/inspiration"),
                    ];
                    let content_y = reset_content_y(h);
                    for (i, (label, image)) in tiles.iter().enumerate() {
                        let (x, y) = reset_tile(cx, content_y, i);
                        let rect = [x, y, 60.0, 69.0];
                        crate::ui::frame_button::draw(
                            batch,
                            atlas,
                            [x, y],
                            &Text::tr(label, &[]),
                            image,
                            true,
                            crate::ui::hovered(cursor, x, y, rect[2], rect[3]),
                            crate::widgets::narration_focused(rect),
                        );
                    }
                }
            }
            SubScreen::TemplateList { .. } => self.draw_templates(batch, frame),
            SubScreen::CreateRealm {
                name,
                description,
                on_description,
                error,
                ..
            } => {
                // `RealmsCreateRealmScreen`: the title, then the name and description
                // fields under their labels (210 wide, as `CommonLayouts.labeledElement`).
                frame.label(batch, "mco.selectServer.create", 12.0);
                // `HeaderAndFooterLayout`: the two 33-tall labeledElements with 8 of
                // spacing make 74, so content y = min(33 + 30, H - 33 - 74).
                let content_y = (h - 107.0).min(63.0);
                let left = cx - 105.0;
                // `CommonLayouts.labeledElement`'s StringWidget keeps the default white.
                batch.text(
                    atlas,
                    &t("mco.configure.world.name"),
                    left,
                    content_y,
                    u32::MAX,
                    true,
                );
                let rect = [left, content_y + 13.0, 210.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                caret.draw_hovered(
                    batch,
                    atlas,
                    (REALMS_CREATE_NAME, name, 32),
                    rect,
                    !*on_description,
                    focused_at,
                    hovered,
                );
                batch.text(
                    atlas,
                    &t("mco.configure.world.description"),
                    left,
                    content_y + 41.0,
                    u32::MAX,
                    true,
                );
                let rect = [left, content_y + 54.0, 210.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                caret.draw_hovered(
                    batch,
                    atlas,
                    (REALMS_CREATE_DESC, description, 32),
                    rect,
                    *on_description,
                    focused_at,
                    hovered,
                );
                if let Some(e) = error {
                    for (i, line) in wrap_lines(e, atlas, w - 40.0).iter().enumerate() {
                        centered(batch, atlas, line, cx, h - 56.0 + i as f32 * 10.0, RED);
                    }
                }
            }
            SubScreen::UploadSelect {
                worlds,
                selected,
                scroll,
                query,
                ..
            } => {
                // `RealmsSelectFileToUploadScreen.init`: the title and a 200-wide search
                // box 4 under it in the 33-tall header (title 0, box 13), then the list
                // from 33 to h - 33, its first entry at +2.
                frame.label(batch, "mco.upload.select.world.title", 0.0);
                let rect = [cx - 100.0, 13.0, 200.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                caret.draw_hovered(
                    batch,
                    atlas,
                    (REALMS_UPLOAD_SEARCH, query, 32),
                    rect,
                    true,
                    focused_at,
                    hovered,
                );
                if query.is_empty() {
                    batch.text(
                        atlas,
                        &t("selectWorld.search"),
                        cx - 96.0,
                        19.0,
                        rgba(64, 64, 64, 255),
                        true,
                    );
                }
                let shown: Vec<&crate::title::WorldEntry> = worlds
                    .iter()
                    .filter(|world| upload_matches(world, query))
                    .collect();
                let (top, bottom) = (33.0, h - 33.0);
                crate::ui::list_background(batch, atlas, top, bottom, false);
                let rx = ((w - 270.0) / 2.0).floor();
                let content = shown.len() as f32 * ROW_HEIGHT;
                let first = batch.vertices.len();
                for (i, world) in shown.iter().enumerate() {
                    let y = top + 2.0 + i as f32 * ROW_HEIGHT - scroll.amount;
                    if y + ROW_HEIGHT <= top || y >= bottom {
                        continue;
                    }
                    if *selected == Some(i) {
                        batch.fill(atlas, rx, y, 270.0, ROW_HEIGHT, 0xFF80_8080);
                        batch.fill(
                            atlas,
                            rx + 1.0,
                            y + 1.0,
                            268.0,
                            ROW_HEIGHT - 2.0,
                            0xFF00_0000,
                        );
                    }
                    // `WorldListEntry.extractContent`: the world's 32x32 `icon.png` at the
                    // content origin (a missing icon shows the unknown-server sprite),
                    // then three lines at contentY+1/+12/+21, the text at contentX + 35.
                    let pixels = self.saves.as_ref().and_then(|saves| {
                        let path = saves.join(&world.folder).join("icon.png");
                        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
                        let mut icons = self.world_icons.borrow_mut();
                        let cached = icons
                            .entry(path.clone())
                            .or_insert_with(|| (std::time::UNIX_EPOCH, None));
                        if cached.0 != modified {
                            *cached = (
                                modified,
                                crate::hud::decode(&path)
                                    .ok()
                                    .filter(|(w, h, _)| *w == 64 && *h == 64)
                                    .map(|(_, _, pixels)| pixels),
                            );
                        }
                        cached.1.clone()
                    });
                    let icon = pixels
                        .as_deref()
                        .and_then(|rgba| icon_sprite(batch, atlas, i, rgba));
                    match icon {
                        Some(sprite) => {
                            batch.sprite_scaled(
                                atlas,
                                &sprite,
                                rx + 2.0,
                                y + 2.0,
                                32.0,
                                32.0,
                                u32::MAX,
                            );
                        }
                        None => {
                            batch.sprite_scaled(
                                atlas,
                                "misc/unknown_server",
                                rx + 2.0,
                                y + 2.0,
                                32.0,
                                32.0,
                                u32::MAX,
                            );
                        }
                    }
                    let text_x = rx + 37.0;
                    batch.text(atlas, &world.name, text_x, y + 3.0, u32::MAX, true);
                    let info = format!("{} · {}", world.folder, world.version);
                    batch.text(atlas, &info, text_x, y + 14.0, 0xFF80_8080, true);
                    let mode = if world.hardcore {
                        "gameMode.hardcore"
                    } else {
                        match world.game_mode {
                            1 => "gameMode.creative",
                            2 => "gameMode.adventure",
                            3 => "gameMode.spectator",
                            _ => "gameMode.survival",
                        }
                    };
                    batch.text(
                        atlas,
                        &t(mode),
                        text_x,
                        y + 23.0,
                        if world.hardcore { RED } else { 0xFF80_8080 },
                        true,
                    );
                }
                batch.clip_since(first, 0.0, top, w, bottom);
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    rx + 270.0 + 8.0,
                    top,
                    bottom,
                    content,
                    scroll.amount,
                );
                if shown.is_empty() {
                    frame.label(batch, "mco.upload.select.world.none", top + 16.0);
                }
            }
            SubScreen::Uploading {
                world,
                progress,
                error,
                done,
                started,
                ..
            } => {
                // `RealmsUploadScreen.extractRenderState`: the status, dots, the bar and the
                // error lines; the upload speed is not shown (the port keeps no rate).
                let running = if progress.completed() {
                    t("mco.upload.verifying")
                } else if progress.started() {
                    crate::lang::tr("mco.upload.uploading", &[&world.name])
                } else {
                    t("mco.upload.preparing")
                };
                let status = match error {
                    Some(upload::UploadError::Cancelled) => t("mco.upload.cancelled"),
                    Some(upload::UploadError::WorldNotClosed) => t("mco.upload.close.failure"),
                    Some(upload::UploadError::Failed(message)) => {
                        crate::lang::tr("mco.upload.failed", &[message])
                    }
                    Some(upload::UploadError::TooLarge) => running.clone(),
                    None if *done => t("mco.upload.done"),
                    None => running,
                };
                centered(batch, atlas, &status, cx, 50.0, u32::MAX);
                if !*done {
                    let elapsed = started.elapsed().as_millis() / 500;
                    let dots = ["", ".", ". .", ". . ."][elapsed as usize % 4];
                    let width = HudBatch::text_width(atlas, &status);
                    batch.text(atlas, dots, cx + width / 2.0 + 5.0, 50.0, u32::MAX, true);
                }
                // `uploadStarted() && !cancelled`: a cancelled upload hides its bar.
                if progress.started() && !progress.is_cancelled() {
                    let percent = transfer_bar(
                        batch,
                        atlas,
                        w,
                        cx,
                        progress.percentage(),
                        "mco.upload.percent",
                    );
                    // `extractUploadSpeed`: `(Unit.humanReadable(bytesPerSecond) + "/s")`
                    // just right of the percentage. The rate is the bytes over the
                    // screen's elapsed time (`UploadStatus.refreshBytesPerSecond`'s idea).
                    let elapsed = started.elapsed().as_secs_f64();
                    let rate = if elapsed > 0.0 {
                        (progress.written() as f64 / elapsed) as u64
                    } else {
                        0
                    };
                    if rate > 0 {
                        let label = format!("({}/s)", human_readable(rate));
                        transfer_speed(batch, atlas, cx, &percent, &label);
                    }
                }
                if let Some(upload::UploadError::TooLarge) = error {
                    centered(
                        batch,
                        atlas,
                        &t("mco.upload.failed.too_big.title"),
                        cx,
                        110.0,
                        RED,
                    );
                    let size = human_readable(upload::SIZE_LIMIT);
                    centered(
                        batch,
                        atlas,
                        &crate::lang::tr("mco.upload.failed.too_big.description", &[&size]),
                        cx,
                        122.0,
                        RED,
                    );
                }
            }
            SubScreen::CreateWorldUpload { .. } => {
                // `AlertScreen.extractRenderState`: the title at 70 over an empty message;
                // the Cancel button is drawn with the screen's buttons.
                frame.label(batch, "mco.create.world.reset.title", 70.0);
            }
            SubScreen::Main => self.draw_main(batch, atlas, cursor, w, h, list_focused),
        }
    }
}

fn transfer_bar(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    w: f32,
    cx: f32,
    percentage: f64,
    key: &str,
) -> String {
    let left = (w - 200.0) / 2.0;
    let right = left + (200.0 * percentage as f32).round();
    batch.fill(atlas, left - 1.0, 79.0, right - left + 2.0, 17.0, u32::MAX);
    batch.fill(
        atlas,
        left,
        80.0,
        (right - left).max(0.0),
        15.0,
        0xFF80_8080,
    );
    let percent = transfer_percent(percentage);
    centered(
        batch,
        atlas,
        &crate::lang::tr(key, &[&percent]),
        cx,
        84.0,
        u32::MAX,
    );
    percent
}

fn transfer_speed(batch: &mut HudBatch, atlas: &HudAtlas, cx: f32, percent: &str, label: &str) {
    let percent_w = HudBatch::text_width(atlas, percent);
    batch.text(
        atlas,
        label,
        cx + (percent_w / 2.0).floor() + 15.0,
        84.0,
        u32::MAX,
        true,
    );
}
