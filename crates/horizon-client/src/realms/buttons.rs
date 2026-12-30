use super::*;

impl Screen {
    pub fn buttons(
        &self,
        w: f32,
        h: f32,
    ) -> Vec<(f32, f32, f32, String, bool, u8, Option<(&'static str, f32)>)> {
        let cx = (w / 2.0).floor();
        let left = cx - (CONTENT_WIDTH / 2.0).floor();
        let t = crate::lang::get;
        let mut buttons = Vec::new();
        let standard_button = |x, y, label, enabled, id| (x, y, 150.0, label, enabled, id, None);
        let wide_button = |y, label, enabled, id| (cx - 100.0, y, 200.0, label, enabled, id, None);

        match &self.subscreen {
            SubScreen::JoinCode { code, job, .. } => {
                // `RealmsJoinRealmWithCodeScreen.init`: the Join Realm button at
                // contentY + 41, then the footer's 200-wide Back.
                let content_y = (h - 94.0).min(63.0);
                buttons.push(wide_button(
                    content_y + 41.0,
                    t("mco.selectServer.joinCode.select"),
                    !code.trim().is_empty() && job.is_none(),
                    20,
                ));
                // The footer is the default 33 tall: the 20-tall button centres 6 into it.
                buttons.push(wide_button(h - 27.0, t("gui.back"), true, 21));
            }
            SubScreen::PendingInvites {
                invites,
                job,
                scroll,
                ..
            } => {
                // The footer is the default 33 tall: Done centres 6 into it.
                buttons.push(wide_button(h - 27.0, t("gui.done"), true, 22));
                if let Some(Ok(list)) = invites {
                    let rx = ((w - 280.0) / 2.0).floor();
                    let (top, bottom) = (33.0, h - 33.0);
                    for (i, _) in list.iter().enumerate() {
                        let row_y = top + 2.0 + i as f32 * ROW_HEIGHT - scroll.amount;
                        if row_y + ROW_HEIGHT <= top || row_y >= bottom {
                            continue;
                        }
                        // The row id is the list index; a list past 78 rows would wrap the
                        // u8, but the visible window never shows that many.
                        let id = match u8::try_from(100 + i as u32 * 2) {
                            Ok(id) => id,
                            Err(_) => continue,
                        };
                        // `Entry`'s SpriteIconButtons: 21 square, the accept one 58 from
                        // the row's content end and the reject 29 behind it, an 18 sprite
                        // inside.
                        buttons.push((
                            rx + 220.0,
                            row_y + 8.0,
                            21.0,
                            String::new(),
                            job.is_none(),
                            id,
                            Some(("pending_invite/accept", 18.0)),
                        ));
                        buttons.push((
                            rx + 249.0,
                            row_y + 8.0,
                            21.0,
                            String::new(),
                            job.is_none(),
                            id + 1,
                            Some(("pending_invite/reject", 18.0)),
                        ));
                    }
                }
            }
            SubScreen::Configure {
                server,
                tab,
                subscription,
                detail,
                tier,
                deleting,
                job,
                ..
            } => {
                // The footer: Play and Back, two 150-wide buttons 8 apart at h - 27.
                buttons.push(standard_button(
                    cx - 154.0,
                    h - 27.0,
                    t("mco.selectServer.play"),
                    can_play(server, session().map(|s| s.uuid)) && job.is_none(),
                    64,
                ));
                buttons.push(standard_button(cx + 4.0, h - 27.0, t("gui.back"), true, 32));
                // RealmsSettingsTab: the region preference and the open/close toggle
                // (vanilla keeps the toggle on this tab), at the row tops the tab's
                // padded column gives them. Both live inside the `ScrollableLayout`, whose
                // scissor hides them outside its view; a widget that is only partly in the
                // view is not offered either, since the button list cannot clip a sprite.
                if *tab == ConfigureTab::Settings {
                    let (rows, content_h) = settings_rows(matches!(tier, Some(Ok(_))));
                    let top = settings_column_top(h, content_h);
                    let max_scroll = (content_h - (h - 24.0 - 33.0)).max(0.0);
                    let scroll = self.settings_scroll.amount.min(max_scroll);
                    let row_y = |row: usize| top + rows[row] + SETTINGS_CELL_PADDING - scroll;
                    let (view_top, view_bottom) = (24.0, h - 33.0);
                    let visible =
                        |y: f32| y >= view_top && y + SETTINGS_WIDGET_HEIGHT <= view_bottom;
                    // The region cell's label, its 13-offset line, then the button 9
                    // under the line.
                    let region_y = row_y(4)
                        + SETTINGS_LABEL_HEIGHT
                        + SETTINGS_LABEL_SPACING
                        + SETTINGS_LABEL_HEIGHT;
                    if visible(region_y) {
                        buttons.push((
                            cx - 106.0,
                            region_y,
                            212.0,
                            t("mco.configure.world.buttons.region_preference"),
                            true,
                            89,
                            None,
                        ));
                    }
                    let toggle = if server.is_open() {
                        t("mco.configure.world.buttons.close")
                    } else {
                        t("mco.configure.world.buttons.open")
                    };
                    if visible(row_y(5)) {
                        buttons.push((
                            cx - 106.0,
                            row_y(5),
                            212.0,
                            toggle,
                            job.is_none(),
                            30,
                            None,
                        ));
                    }
                }
                // RealmsSubscriptionTab's own two buttons, where the draw centred the
                // column (Extend, then a 2px spacer over Delete).
                if *tab == ConfigureTab::Subscription && matches!(subscription, Some(Ok(_))) {
                    let (extend_y, delete_y) = self.subscription_buttons.get();
                    buttons.push(wide_button(
                        extend_y,
                        t("mco.configure.world.subscription.extend"),
                        true,
                        66,
                    ));
                    buttons.push(wide_button(
                        delete_y,
                        t("mco.configure.world.delete.button"),
                        server.expired && deleting.is_none(),
                        65,
                    ));
                }
                // RealmsWorldsTab: World Options and the Reset/New World button (Backup
                // follows in its PR); vanilla stacks the three, the port adds Reset below
                // RealmsWorldsTab: World Options, World Backups and Reset/New World, three
                // 150-wide buttons 8 apart under the slots (`GridLayout.spacing(8)`).
                if *tab == ConfigureTab::Worlds
                    && let Some(Ok(detail)) = detail
                {
                    let active = detail.slots.get(&detail.active_slot);
                    let empty = active.is_none_or(|slot| slot.options.empty);
                    let minigame = server.world_type == "MINIGAME";
                    let x0 = ((w - 278.0) / 2.0).floor();
                    let y0 = 24.0 + ((h - 57.0 - 176.0) / 6.0).trunc();
                    buttons.push(standard_button(
                        x0 + 64.0,
                        y0 + 100.0,
                        t("mco.configure.world.buttons.options"),
                        !server.expired && !minigame,
                        94,
                    ));
                    // `RealmsWorldsTab`: `backupButton.active = !isMinigame()`.
                    buttons.push(standard_button(
                        x0 + 64.0,
                        y0 + 128.0,
                        t("mco.configure.world.backup"),
                        !minigame,
                        170,
                    ));
                    let reset = if minigame {
                        t("mco.configure.world.buttons.switchminigame")
                    } else if empty {
                        t("mco.configure.world.buttons.newworld")
                    } else {
                        t("mco.configure.world.buttons.resetworld")
                    };
                    buttons.push(standard_button(
                        x0 + 64.0,
                        y0 + 156.0,
                        reset,
                        !server.expired,
                        90,
                    ));
                }
                if self.players_ready() {
                    // `init`'s actions row: Invite Player and the invite codes, two
                    // default-width buttons 8 apart, bottom-aligned under the list.
                    // The tab's actions row: 8 under the list's `contentHeight - 36`
                    // (list bottom h-68), so the buttons sit at h-60.
                    buttons.push(standard_button(
                        cx - 154.0,
                        h - 60.0,
                        t("mco.configure.world.buttons.invite"),
                        true,
                        67,
                    ));
                    buttons.push(standard_button(
                        cx + 4.0,
                        h - 60.0,
                        t("mco.configure.world.buttons.invite_codes"),
                        true,
                        68,
                    ));
                }
            }
            SubScreen::RegionPreference { selected, .. } => {
                // `RealmsPreferredRegionSelectionScreen`: two 150-wide buttons 8 apart
                // in the default footer; Done needs a selection.
                let x = (w - 308.0) / 2.0;
                buttons.push(standard_button(
                    x,
                    h - 27.0,
                    t("gui.done"),
                    selected.is_some(),
                    87,
                ));
                buttons.push(standard_button(
                    x + 158.0,
                    h - 27.0,
                    t("gui.cancel"),
                    true,
                    86,
                ));
            }
            SubScreen::SlotOptions {
                server,
                slot,
                difficulty,
                game_mode,
                force_game_mode,
                job,
                ..
            } => {
                // `RealmsSlotOptionsScreen`: two 150-wide columns at content top + 41 and
                // + 69, and the footer's Continue/Cancel centred in the 33-tall footer.
                let normal = server.world_type == "NORMAL";
                let hardcore = slot.is_hardcore();
                let warning = matches!(
                    server.world_type.as_str(),
                    "ADVENTUREMAP" | "INSPIRATION" | "EXPERIENCE"
                );
                let content_top = if warning { 88.0 } else { 63.0 } + 41.0;
                let on_off = |on: bool| {
                    if on {
                        t("options.on")
                    } else {
                        t("options.off")
                    }
                };
                buttons.push(standard_button(
                    cx - 154.0,
                    content_top,
                    crate::lang::tr(
                        "options.generic_value",
                        &[&t("options.difficulty"), &t(DIFFICULTIES[*difficulty])],
                    ),
                    !hardcore,
                    95,
                ));
                buttons.push(standard_button(
                    cx + 4.0,
                    content_top,
                    crate::lang::tr(
                        "options.generic_value",
                        &[&t("selectWorld.gameMode"), &t(GAME_MODES[*game_mode])],
                    ),
                    !hardcore,
                    96,
                ));
                buttons.push(standard_button(
                    cx - 154.0,
                    content_top + 28.0,
                    crate::lang::tr(
                        "options.generic_value",
                        &[
                            &t("mco.configure.world.forceGameMode"),
                            &on_off(*force_game_mode),
                        ],
                    ),
                    normal && !hardcore,
                    97,
                ));
                buttons.push(standard_button(
                    cx - 154.0,
                    h - 27.0,
                    t("gui.continue"),
                    job.is_none(),
                    98,
                ));
                buttons.push(standard_button(
                    cx + 4.0,
                    h - 27.0,
                    t("gui.cancel"),
                    true,
                    99,
                ));
            }
            SubScreen::Backups {
                backups,
                restore_job,
                download_task,
                ..
            } => {
                if restore_job.is_some() || download_task.is_some() {
                    // `RealmsLongRunningMcoTaskScreen`'s only button: Cancel.
                    let top = task_stack_top((w, h));
                    buttons.push(standard_button(
                        cx - 75.0,
                        top + 102.0,
                        t("gui.cancel"),
                        true,
                        193,
                    ));
                } else {
                    // `RealmsBackupScreen.init`: Download Latest and Back, two default
                    // 150-wide buttons 8 apart at h - 27. `downloadButton.active` starts
                    // false and turns true once a non-empty list is in (`fetchRealmsBackups`).
                    let can_download = matches!(backups, Some(Ok(list)) if !list.is_empty());
                    buttons.push(standard_button(
                        cx - 154.0,
                        h - 27.0,
                        t("mco.backup.button.download"),
                        can_download,
                        192,
                    ));
                    buttons.push(standard_button(
                        cx + 4.0,
                        h - 27.0,
                        t("gui.back"),
                        true,
                        190,
                    ));
                }
            }
            SubScreen::DownloadLatest { done, .. } => {
                // `RealmsDownloadLatestWorldScreen.init`: a 200-wide Cancel at h - 42
                // (Done once the worker answered).
                let label = if *done {
                    t("gui.done")
                } else {
                    t("gui.cancel")
                };
                buttons.push((
                    ((w - 200.0) / 2.0).floor(),
                    h - 42.0,
                    200.0,
                    label,
                    true,
                    195,
                    None,
                ));
            }
            SubScreen::BackupInfo { .. } => {
                // `RealmsBackupInfoScreen.init`: a default 150-wide Back in the footer.
                buttons.push(standard_button(
                    cx - 75.0,
                    h - 27.0,
                    t("gui.back"),
                    true,
                    191,
                ));
            }
            SubScreen::InviteCodes {
                codes,
                list_job,
                job,
                selected,
                ..
            } => {
                // `RealmsInviteCodesScreen`: a footer of two rows, Copy/Delete/Edit 97
                // wide over Create/Back 150 wide, 8 apart (`FOOTER_HEIGHT` 64).
                let fetched = matches!(codes, Some(Ok(_)));
                let count = codes
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map_or(0, |list| list.len());
                let busy = list_job.is_some() || job.is_some();
                let idle = |enabled: bool| enabled && !busy;
                let row1 = h - 56.0;
                let x0 = ((w - 307.0) / 2.0).floor();
                buttons.push((
                    x0,
                    row1,
                    97.0,
                    t("mco.configure.world.invite_codes.copy"),
                    idle(selected.is_some()),
                    180,
                    None,
                ));
                buttons.push((
                    x0 + 105.0,
                    row1,
                    97.0,
                    t("mco.configure.world.invite_codes.delete"),
                    idle(selected.is_some()),
                    181,
                    None,
                ));
                buttons.push((
                    x0 + 210.0,
                    row1,
                    97.0,
                    t("mco.configure.world.invite_codes.edit"),
                    idle(selected.is_some()),
                    182,
                    None,
                ));
                let x = ((w - 308.0) / 2.0).floor();
                buttons.push(standard_button(
                    x,
                    h - 28.0,
                    t("mco.configure.world.invite_codes.create"),
                    idle(fetched && count < 5),
                    160,
                ));
                // `onClose` only runs while the back button is active; a fetch or a
                // create/delete turns it off (`setControlsActive(false)`).
                buttons.push(standard_button(
                    x + 158.0,
                    h - 28.0,
                    t("gui.back"),
                    !busy,
                    161,
                ));
            }
            SubScreen::EditCode { active, job, .. } => {
                let on_off = if *active {
                    t("options.on")
                } else {
                    t("options.off")
                };
                // `init`'s Active cycle button: the top grid's second column, 8 past the
                // 200-wide code column, vertically centred in its 22-tall row (64).
                buttons.push((
                    cx - 154.0 + 200.0 + 8.0,
                    64.0,
                    100.0,
                    format!(
                        "{}: {on_off}",
                        t("mco.configure.world.invite_codes.edit.active")
                    ),
                    job.is_none(),
                    162,
                    None,
                ));
                // The footer's 2x2 grid of 150-wide buttons in the 64-tall footer: rows
                // centred 8 in, Copy,Delete over Done,Back.
                buttons.push(standard_button(
                    cx - 154.0,
                    h - 56.0,
                    t("mco.configure.world.invite_codes.copy"),
                    true,
                    163,
                ));
                buttons.push(standard_button(
                    cx + 4.0,
                    h - 56.0,
                    t("mco.configure.world.invite_codes.delete"),
                    job.is_none(),
                    164,
                ));
                buttons.push(standard_button(
                    cx - 154.0,
                    h - 28.0,
                    t("gui.done"),
                    job.is_none(),
                    165,
                ));
                // `setControlsActive(false)` turns Back off while a request runs.
                buttons.push(standard_button(
                    cx + 4.0,
                    h - 28.0,
                    t("gui.back"),
                    job.is_none(),
                    166,
                ));
            }
            SubScreen::Invite { job, .. } => {
                // `RealmsInviteScreen.init`: the Invite button 8 under the field (104),
                // the 200-wide Back in the 33-tall footer (h - 27).
                buttons.push(wide_button(
                    104.0,
                    t("mco.configure.world.buttons.invite"),
                    job.is_none(),
                    80,
                ));
                buttons.push(wide_button(h - 27.0, t("gui.back"), true, 81));
            }
            SubScreen::AddRealm { .. } => {
                // `RealmsHeader.createLayout`: Join Realm on the left of the 308 content,
                // the invite and news buttons 4 apart on its right.
                let signed_in = session().is_some();
                let join = t("mco.selectServer.joinRealm");
                buttons.push((
                    cx - 154.0,
                    12.0,
                    self.join_width.get().max(40.0),
                    join,
                    signed_in,
                    14,
                    None,
                ));
                buttons.push((
                    cx + 154.0 - 20.0 - 20.0 - 4.0,
                    12.0,
                    20.0,
                    String::new(),
                    signed_in,
                    15,
                    Some(("icon/invite", 14.0)),
                ));
                buttons.push((
                    cx + 154.0 - 20.0,
                    12.0,
                    20.0,
                    String::new(),
                    self.news_link.is_some(),
                    16,
                    Some(("icon/news", 14.0)),
                ));
                // `RealmsPdpScreen`'s footer: two buttons 8 apart, the buy one carrying the
                // PDP's own title.
                // `RealmsPdpScreen.init`: a trial swaps the buy button for
                // Try for Free (START_REALMS_TRIAL instead of BUY_REALMS).
                let (_, label) = match &self.subscreen {
                    SubScreen::AddRealm { trial: true, .. } => (true, t("mco.pdp.tryForFree")),
                    _ => (false, t("mco.selectServer.purchase")),
                };
                buttons.push(standard_button(cx - 154.0, h - 27.0, label, true, 40));
                buttons.push(standard_button(cx + 4.0, h - 27.0, t("gui.back"), true, 41));
            }
            // `PopupScreen.buildButtonRow`: OK and the optional URL button, centered.
            SubScreen::Popup(Popup::Notice { url, .. }) => {
                // The row the draw laid out: the URL button first, OK last
                // (`RealmsNotification.InfoPopup.buildScreen`).
                let rects = self.notice_buttons.get();
                if let Some((_, label)) = url {
                    buttons.push((
                        rects[0][0],
                        rects[0][1],
                        rects[0][2],
                        label.clone(),
                        true,
                        57,
                        None,
                    ));
                }
                buttons.push((
                    rects[1][0],
                    rects[1][1],
                    rects[1][2],
                    t("gui.ok"),
                    true,
                    56,
                    None,
                ));
            }
            // `ConfirmLinkScreen.addButtons`: Open in Browser, Copy to Clipboard and Cancel,
            // 100 wide each where its message laid them out (`Choice::new`).
            SubScreen::Popup(Popup::OpenLink { .. }) => {
                let labels = [t("chat.link.open"), t("chat.copy"), t("gui.cancel")];
                for (i, (x, y)) in self.link_buttons.get().into_iter().enumerate() {
                    buttons.push((x, y, 100.0, labels[i].clone(), true, 53 + i as u8, None));
                }
            }
            // `RealmsConfirmScreen.init`: Yes and No, 100 wide, 10 apart at row(9) —
            // w/2 - 105 and w/2 + 5.
            SubScreen::Popup(Popup::Uninvite { .. }) => {
                buttons.push((cx - 105.0, 157.0, 100.0, t("gui.yes"), true, 50, None));
                buttons.push((cx + 5.0, 157.0, 100.0, t("gui.no"), true, 51, None));
            }
            // `warningAcknowledgePopupScreen`: a single OK (`buildButtonRow` gives one
            // button the full 150).
            SubScreen::Popup(Popup::DownloadOversized { .. }) => {
                let [x, y, bw, _] = self.popup_buttons.get()[0];
                buttons.push((x, y, bw, t("gui.ok"), true, 194, None));
            }
            SubScreen::Popup(_) => {
                // `PopupScreen.buildButtonRow`'s Continue and Cancel, where the draw laid
                // the row out.
                for (i, [x, y, bw, _]) in self.popup_buttons.get().into_iter().enumerate() {
                    let label = if i == 0 {
                        t("gui.continue")
                    } else {
                        t("gui.cancel")
                    };
                    buttons.push((x, y, bw, label, true, 50 + i as u8, None));
                }
            }
            SubScreen::Connecting { .. } => {
                // `RealmsLongRunningMcoTaskScreen`: the 150-wide Cancel 102 into the stack.
                let top = task_stack_top((w, h));
                buttons.push(standard_button(
                    cx - 75.0,
                    top + 102.0,
                    t("gui.cancel"),
                    true,
                    52,
                ));
            }
            SubScreen::Error { .. } => {
                // `RealmsGenericErrorScreen.init`: OK, 200 wide at h - 52.
                buttons.push(wide_button(h - 52.0, t("gui.ok"), true, 91));
            }
            SubScreen::Terms { .. } => {
                // `RealmsTermsScreen.init`: (width / 4 - 2)-wide Agree and Disagree at
                // (width / 4, row(12)) and (width / 2 + 4, row(12)).
                let column = (w / 4.0).floor() - 2.0;
                buttons.push((
                    (w / 4.0).floor(),
                    196.0,
                    column,
                    t("mco.terms.buttons.agree"),
                    true,
                    23,
                    None,
                ));
                buttons.push((
                    (w / 2.0).floor() + 4.0,
                    196.0,
                    column,
                    t("mco.terms.buttons.disagree"),
                    true,
                    24,
                    None,
                ));
            }
            SubScreen::ResetWorld { reset, .. } => {
                if reset.is_some() {
                    // `RealmsLongRunningMcoTaskScreen`: the tasks' screen only offers Cancel.
                    let top = task_stack_top((w, h));
                    buttons.push(standard_button(
                        cx - 75.0,
                        top + 102.0,
                        t("gui.cancel"),
                        true,
                        88,
                    ));
                } else {
                    buttons.push(standard_button(
                        cx - 75.0,
                        h - 27.0,
                        t("gui.back"),
                        true,
                        76,
                    ));
                }
            }
            SubScreen::TemplateList {
                templates,
                selected,
                select,
                ..
            } => {
                if select.is_some() {
                    // `RealmsLongRunningMcoTaskScreen` replaced the list while the minigame
                    // switch runs: only its Cancel.
                    let top = task_stack_top((w, h));
                    buttons.push(standard_button(
                        cx - 75.0,
                        top + 102.0,
                        t("gui.cancel"),
                        true,
                        88,
                    ));
                    return buttons;
                }
                // `RealmsSelectWorldTemplateScreen`'s footer: trailer, select, cancel and the
                // publisher page, four 100-wide buttons 8 apart (424 total, or 212 either
                // side of the centre), at h - 27. Trailer and publisher are `visible =
                // false` until a template with those links is selected — their slots stay
                // reserved, they just do not draw or focus.
                let chosen = selected.and_then(|i| templates.get(i));
                let x = |i: usize| cx - 212.0 + i as f32 * 108.0;
                if chosen.is_some_and(|template| template.trailer.is_some()) {
                    buttons.push((
                        x(0),
                        h - 27.0,
                        100.0,
                        t("mco.template.button.trailer"),
                        true,
                        79,
                        None,
                    ));
                }
                buttons.push((
                    x(1),
                    h - 27.0,
                    100.0,
                    t("mco.template.button.select"),
                    chosen.is_some() && select.is_none(),
                    77,
                    None,
                ));
                buttons.push((x(2), h - 27.0, 100.0, t("gui.cancel"), true, 78, None));
                if chosen.is_some_and(|template| template.link.is_some()) {
                    buttons.push((
                        x(3),
                        h - 27.0,
                        100.0,
                        t("mco.template.button.publisher"),
                        true,
                        92,
                        None,
                    ));
                }
            }
            SubScreen::CreateRealm { name, .. } => {
                // `RealmsCreateRealmScreen.init`: Continue stays inactive while the name is
                // blank; two default 150-wide buttons 8 apart in the 33-tall footer.
                let x = (w - 308.0) / 2.0;
                buttons.push(standard_button(
                    x,
                    h - 27.0,
                    t("gui.continue"),
                    !name.trim().is_empty(),
                    42,
                ));
                buttons.push(standard_button(
                    x + 158.0,
                    h - 27.0,
                    t("gui.back"),
                    true,
                    43,
                ));
            }
            SubScreen::UploadSelect {
                worlds,
                selected,
                query,
                ..
            } => {
                // `RealmsSelectFileToUploadScreen.init`: two default 150-wide buttons 8
                // apart in the 33-tall footer (h - 27); Upload needs a selected row of
                // the filtered list.
                let x = (w - 308.0) / 2.0;
                let shown = worlds
                    .iter()
                    .filter(|world| upload_matches(world, query))
                    .count();
                buttons.push(standard_button(
                    x,
                    h - 27.0,
                    t("mco.upload.button.name"),
                    selected.is_some_and(|i| i < shown),
                    82,
                ));
                buttons.push(standard_button(
                    x + 158.0,
                    h - 27.0,
                    t("gui.back"),
                    true,
                    83,
                ));
            }
            SubScreen::Uploading { progress, done, .. } => {
                // `RealmsUploadScreen.init`: Done/Cancel is the default 150-wide button in
                // the 33-tall footer (h - 27), and Cancel is off while the answer verifies.
                if *done {
                    buttons.push(standard_button(
                        cx - 75.0,
                        h - 27.0,
                        t("gui.done"),
                        true,
                        85,
                    ));
                } else {
                    buttons.push(standard_button(
                        cx - 75.0,
                        h - 27.0,
                        t("gui.cancel"),
                        !progress.completed(),
                        84,
                    ));
                }
            }
            SubScreen::CreateWorldUpload { .. } => {
                // `AlertScreen.init`: Cancel is the 150-wide button at
                // `clamp(90 + textHeight + 12, h / 6 + 96, h - 24)`, the message empty.
                let y = (h / 6.0 + 96.0).max(102.0_f32.min(h - 24.0));
                buttons.push(standard_button(cx - 75.0, y, t("gui.cancel"), true, 93));
            }
            SubScreen::Main => {
                let signed_in = session().is_some();
                // `RealmsHeader.createLayout`: join on the left of the 308 content, the
                // invite and news buttons 4 apart on its right.
                buttons.push((
                    left,
                    12.0,
                    self.join_width.get().max(40.0),
                    t("mco.selectServer.joinRealm"),
                    signed_in,
                    14,
                    None,
                ));
                buttons.push((
                    left + CONTENT_WIDTH - 20.0 - 20.0 - 4.0,
                    12.0,
                    20.0,
                    String::new(),
                    signed_in,
                    15,
                    Some(("icon/invite", 14.0)),
                ));
                buttons.push((
                    left + CONTENT_WIDTH - 20.0,
                    12.0,
                    20.0,
                    String::new(),
                    self.news_link.is_some(),
                    16,
                    Some(("icon/news", 14.0)),
                ));

                match self.layout_state() {
                    LayoutState::List => {
                        let server = self.selected_server();
                        let uuid = session().map(|s| s.uuid);
                        let owned = server.zip(uuid).is_some_and(|(s, u)| s.owned_by(u));
                        // `RealmsServer.shouldPlayButtonBeActive`: unexpired, open, and
                        // compatible (or an upgrade, or the player's own Realm).
                        let can_play = server.is_some_and(|s| can_play(s, uuid));
                        let expired = server.is_some_and(|s| s.expired);
                        // `updateLayout`'s footer: the grid centred in 66 puts row 1 at
                        // h-55 and row 2 24 lower.
                        let row1 = h - 55.0;
                        let row2 = h - 31.0;
                        buttons.push((
                            left,
                            row1,
                            100.0,
                            t("mco.selectServer.play"),
                            can_play,
                            1,
                            None,
                        ));
                        // `RealmsMainScreen.updateButtonStates`: a self-owned Realm
                        // that is not uninitialized.
                        buttons.push((
                            left + 104.0,
                            row1,
                            100.0,
                            t("mco.selectServer.configure"),
                            owned && server.is_some_and(|s| s.state != "UNINITIALIZED"),
                            10,
                            None,
                        ));
                        buttons.push((
                            left + 208.0,
                            row1,
                            100.0,
                            t("mco.selectServer.expiredRenew"),
                            owned && expired,
                            11,
                            None,
                        ));
                        buttons.push((
                            left,
                            row2,
                            100.0,
                            t("mco.selectServer.leave"),
                            server.is_some() && uuid.is_some() && !owned && self.leaving.is_none(),
                            12,
                            None,
                        ));
                        buttons.push((
                            left + 104.0,
                            row2,
                            100.0,
                            self.add_realm_label(),
                            true,
                            13,
                            None,
                        ));
                        buttons.push((left + 208.0, row2, 100.0, t("gui.back"), true, 2, None));
                    }
                    LayoutState::NoRealms | LayoutState::Loading => {
                        // `updateButtonStates`: Add Realm and Join Realm are off while
                        // the list is still LOADING (a failed fetch keeps it loading).
                        let add_enabled =
                            !matches!(self.state, FetchState::Loading(_) | FetchState::Error(_));
                        if matches!(self.state, FetchState::Error(_)) {
                            buttons.push((
                                cx - 154.0,
                                h - 31.0,
                                100.0,
                                t("mco.errorMessage.retry"),
                                true,
                                17,
                                None,
                            ));
                            buttons.push((
                                cx - 50.0,
                                h - 31.0,
                                100.0,
                                self.add_realm_label(),
                                add_enabled,
                                13,
                                None,
                            ));
                            buttons.push((
                                cx + 54.0,
                                h - 31.0,
                                100.0,
                                t("gui.back"),
                                true,
                                2,
                                None,
                            ));
                        } else {
                            buttons.push((
                                cx - 102.0,
                                h - 31.0,
                                100.0,
                                self.add_realm_label(),
                                add_enabled,
                                13,
                                None,
                            ));
                            buttons.push((cx + 2.0, h - 31.0, 100.0, t("gui.back"), true, 2, None));
                        }
                    }
                }
            }
        }
        buttons
    }
}
