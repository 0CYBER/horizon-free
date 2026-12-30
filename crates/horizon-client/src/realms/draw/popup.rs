use super::*;

impl Screen {
    pub(super) fn draw_popup(
        &self,
        batch: &mut HudBatch,
        frame: Frame<'_>,
        caret: &mut crate::ui::Caret,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
        popup: &Popup,
    ) {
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
        match popup {
            // `PopupScreen`: the list behind (`backgroundScreen`), dimmed, then the panel
            // with its 130x64 image, the 214-wide message and the button row.
            Popup::Notice {
                title,
                message,
                image,
                url,
                ..
            } => {
                self.draw_main(batch, atlas, cursor, w, h, false);
                batch.fill(atlas, 0.0, 0.0, w, h, rgba(16, 16, 16, 192));
                let lines = if message.is_empty() {
                    Vec::new()
                } else {
                    wrap_lines(message, atlas, 214.0)
                };
                let image = image.as_ref().and_then(|identifier| {
                    let key = identifier.strip_prefix("minecraft:").unwrap_or(identifier);
                    let key = key.strip_prefix("textures/").unwrap_or(key);
                    let key = key.strip_suffix(".png").unwrap_or(key);
                    atlas.sprites.contains_key(key).then(|| key.to_owned())
                });
                let n: f32 = if url.is_some() { 2.0 } else { 1.0 };
                let button_w = ((214.0 - 6.0 * (n - 1.0)) / n).min(150.0);
                let mut height = 9.0 + 12.0 + 20.0;
                if image.is_some() {
                    height += 12.0 + 64.0;
                }
                if !lines.is_empty() {
                    height += 12.0 + lines.len() as f32 * 10.0;
                }
                let (left, top) = popup_panel(batch, atlas, w, h, height);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let mut y = top;
                let heading = Text::literal(title.clone()).bold();
                let tw = HudBatch::text_width(atlas, title);
                batch.text_styled(atlas, &heading, cx - (tw / 2.0).floor(), y, u32::MAX, true);
                y += 9.0 + 12.0;
                if let Some(image) = &image {
                    crate::ui::blit_sprite(
                        batch,
                        atlas,
                        image,
                        cx - 65.0,
                        y,
                        130.0,
                        64.0,
                        u32::MAX,
                    );
                    y += 64.0 + 12.0;
                }
                for line in &lines {
                    let lw = HudBatch::text_width(atlas, line);
                    batch.text(atlas, line, cx - (lw / 2.0).floor(), y, u32::MAX, true);
                    y += 10.0;
                }
                let by = top + height - 20.0;
                let row: f32 = button_w * n + 6.0 * (n - 1.0);
                let bx = left + ((214.0 - row) / 2.0).floor();
                // `buildScreen`'s row: the URL button comes first, OK last.
                let mut rects = [[0.0; 4]; 2];
                let mut x = bx;
                if let Some((_, label)) = url {
                    let label = Text::literal(label.clone());
                    let hovered = crate::ui::hovered(cursor, x, by, button_w, 20.0);
                    crate::ui::button(batch, atlas, x, by, button_w, 20.0, &label, true, hovered);
                    rects[0] = [x, by, button_w, 20.0];
                    x += button_w + 6.0;
                }
                let ok = Text::literal(crate::lang::get("gui.ok"));
                let hovered = crate::ui::hovered(cursor, x, by, button_w, 20.0);
                crate::ui::button(batch, atlas, x, by, button_w, 20.0, &ok, true, hovered);
                rects[1] = [x, by, button_w, 20.0];
                self.notice_buttons.set(rects);
            }
            // `RealmsConfirmScreen`: the question at row(3), the player's name at row(5)
            // (`RealmsPlayersTab.uninvite`), white and centred, over the plain background.
            Popup::Uninvite { player, .. } => {
                frame.label(batch, "mco.question", 79.0);
                let message = crate::lang::tr(
                    "mco.configure.world.uninvite.player",
                    &[&player.name as &dyn std::fmt::Display],
                );
                centered(batch, atlas, &message, cx, 105.0, u32::MAX);
            }
            // `ConfirmLinkScreen`: chat.link.confirmTrusted as its title, the link as its
            // message, and Open in Browser / Copy to Clipboard / Cancel 100 wide each.
            Popup::OpenLink { url, .. } => {
                let layout = crate::confirm_screen::Choice::new(
                    &atlas.font,
                    (w, h),
                    &Text::translate("chat.link.confirmTrusted", &[]),
                    &Text::literal(url),
                    3,
                    100.0,
                );
                for (line, x, y) in &layout.lines {
                    batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
                }
                self.link_buttons
                    .set([layout.buttons[0], layout.buttons[1], layout.buttons[2]]);
            }
            popup => {
                // `PopupScreen.extractRenderState` draws its `backgroundScreen` first, then
                // the transparent gradient: the leave and resource-pack questions sit over
                // the list, the close question over the settings tab with its draft.
                let underlay = match popup {
                    Popup::Leave(_) | Popup::ResourcePack { .. } => Some(SubScreen::Main),
                    Popup::CloseWorld {
                        server,
                        settings,
                        detail,
                        tier,
                    } => Some(SubScreen::Configure {
                        server: server.clone(),
                        tab: ConfigureTab::Settings,
                        subscription: None,
                        subscription_job: None,
                        detail: detail.clone(),
                        detail_job: None,
                        deleting: None,
                        switching_slot: None,
                        member_job: None,
                        settings: Some(settings.clone()),
                        players_scroll: crate::ui::Scroll::default(),
                        tier: tier.clone(),
                        tier_job: None,
                        regions: None,
                        regions_job: None,
                        saving: None,
                        error: None,
                        job: None,
                    }),
                    // Both backup popups draw the same list behind them.
                    Popup::RestoreBackup {
                        server,
                        slot_id,
                        list,
                        selected,
                        ..
                    }
                    | Popup::DownloadLatest {
                        server,
                        slot_id,
                        list,
                        selected,
                    } => Some(SubScreen::Backups {
                        server: server.clone(),
                        slot_id: *slot_id,
                        backups: Some(Ok(list.clone())),
                        list_job: None,
                        restore_job: None,
                        download_task: None,
                        selected: *selected,
                        scroll: crate::ui::Scroll::default(),
                    }),
                    // `warningAcknowledgePopupScreen(this, ...)`: the download screen,
                    // still in its `mco.download.preparing` state, behind the dim.
                    Popup::DownloadOversized {
                        server,
                        slot_id,
                        download,
                        world_name,
                        started,
                    } => Some(SubScreen::DownloadLatest {
                        server: server.clone(),
                        slot_id: *slot_id,
                        download: download.clone(),
                        world_name: world_name.clone(),
                        size_job: None,
                        progress: Arc::new(download::DownloadProgress::default()),
                        job: None,
                        error: None,
                        done: false,
                        started: *started,
                        speed: std::cell::Cell::new((0, Instant::now(), 0)),
                    }),
                    _ => None,
                };
                if let Some(subscreen) = underlay {
                    let mut parent = self.clone();
                    parent.subscreen = subscreen;
                    parent.draw(
                        batch,
                        atlas,
                        caret,
                        focused_at,
                        cursor,
                        w,
                        h,
                        list_focused,
                        &mut |_, _| {},
                    );
                }
                // `PopupScreen`: the dimmed background, the `popup/background` panel — the
                // 250-wide default minus its 18 border on each side, so 214 of content —
                // the bold title, the wrapped message and `buildButtonRow`'s buttons,
                // 6 apart and at most 150 wide (`RealmsPopups` picks the title).
                // `Screen.extractTransparentBackground`: `fillGradient` from
                // 0xC0101010 to 0xD0101010 down the screen.
                batch.fill_gradient(atlas, (0.0, 0.0, w, h), 0xC010_1010, 0xD010_1010);
                let message = match popup {
                    Popup::Leave(_) => t("mco.configure.world.leave.question.line1"),
                    Popup::ResourcePack { .. } => t("mco.configure.world.resourcepack.question"),
                    Popup::Delete(_) => t("mco.configure.world.delete.question.line1"),
                    // `restoreClicked`: the backup's short date and its age.
                    Popup::RestoreBackup { backup, .. } => crate::lang::tr(
                        "mco.configure.world.restore.question.line1",
                        &[
                            &short_date_text(backup.last_modified),
                            &age_presentation(backup.last_modified),
                        ],
                    ),
                    Popup::SwitchSlot { .. } | Popup::SwitchEmpty { .. } => {
                        t("mco.configure.world.slot.switch.question.line1")
                    }
                    Popup::CloseWorld { .. } => t("mco.configure.world.close.question.line1"),
                    // `downloadClicked`: `infoPopupScreen`'s question.
                    Popup::DownloadLatest { .. } => {
                        t("mco.configure.world.restore.download.question.line1")
                    }
                    // `checkDownloadSize`: the 5 GiB warning, one line break included.
                    Popup::DownloadOversized { .. } => crate::lang::tr(
                        "mco.download.confirmation.oversized",
                        &[&human_readable(download::SIZE_LIMIT)],
                    ),
                    // Asked as `RealmsConfirmScreen`, drawn above.
                    Popup::Uninvite { .. } => String::new(),
                    // Asked as `ConfirmLinkScreen`, drawn above.
                    Popup::OpenLink { .. } => String::new(),
                    // Drawn as a `PopupScreen` above.
                    Popup::Notice { .. } => String::new(),
                };
                let (title, color) = match popup {
                    // `RealmsPopups.warningPopupScreen` asks the delete question.
                    // `warningPopupScreen` asks the delete and restore questions.
                    Popup::Delete(_) | Popup::RestoreBackup { .. } => ("mco.warning", RED),
                    // `warningAcknowledgePopupScreen`'s title is the warning too.
                    Popup::DownloadOversized { .. } => ("mco.warning", RED),
                    // `customPopupScreen` keeps the given title's own colour.
                    Popup::CloseWorld { .. } => {
                        ("mco.configure.world.close.question.title", u32::MAX)
                    }
                    _ => ("mco.info", INFO),
                };
                // `MultiLineTextWidget`: 9 per line, `buildButtonRow` 20 tall.
                let lines = wrap_lines(&message, atlas, 214.0);
                let height = 9.0 + 12.0 + lines.len() as f32 * 9.0 + 12.0 + 20.0;
                let (left, top) = popup_panel(batch, atlas, w, h, height);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let heading = Text::translate(title, &[]).bold();
                let tw = HudBatch::text_width(atlas, &t(title));
                batch.text_styled(atlas, &heading, cx - (tw / 2.0).floor(), top, color, true);
                for (i, line) in lines.iter().enumerate() {
                    centered(
                        batch,
                        atlas,
                        line,
                        cx,
                        top + 9.0 + 12.0 + i as f32 * 9.0,
                        u32::MAX,
                    );
                }
                // `buildButtonRow`'s two buttons: (214 - 6) / 2 = 104 wide, 6 apart, the
                // row as wide as the content. A single button takes `min(214, 150)`.
                let by = top + height - 20.0;
                if matches!(popup, Popup::DownloadOversized { .. }) {
                    self.popup_buttons
                        .set([[left + 32.0, by, 150.0, 20.0], [0.0; 4]]);
                } else {
                    self.popup_buttons
                        .set([[left, by, 104.0, 20.0], [left + 110.0, by, 104.0, 20.0]]);
                }
            }
        }
    }
}

fn popup_panel(batch: &mut HudBatch, atlas: &HudAtlas, w: f32, h: f32, height: f32) -> (f32, f32) {
    let top = ((h - height) / 2.0).floor();
    let left = ((w - 214.0) / 2.0).floor();
    if atlas.sprites.contains_key("gui/sprites/popup/background") {
        crate::ui::blit_sprite(
            batch,
            atlas,
            "gui/sprites/popup/background",
            left - 18.0,
            top - 18.0,
            214.0 + 36.0,
            height + 36.0,
            u32::MAX,
        );
    } else {
        batch.fill(
            atlas,
            left - 18.0,
            top - 18.0,
            214.0 + 36.0,
            height + 36.0,
            rgba(16, 16, 16, 255),
        );
    }
    (left, top)
}
