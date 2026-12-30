use super::*;

impl Screen {
    pub fn click(&mut self, hit: Option<u8>, x: f32, y: f32, (w, h): (f32, f32)) -> Outcome {
        self.list_clicked = false;
        // A running backup task replaces the list. Only Cancel belongs to it.
        if let SubScreen::Backups {
            restore_job,
            download_task,
            ..
        } = &self.subscreen
            && (restore_job.is_some() || download_task.is_some())
            && hit != Some(193)
        {
            return Outcome::None;
        }
        if hit.is_none()
            && let Some((outcome, action_clicked)) = self.press_players((x, y), (w, h))
        {
            self.list_clicked = action_clicked;
            return outcome;
        }
        // `RealmsTermsScreen.mouseClicked`: a click on the underlined link opens
        // `CommonLinks.REALMS_TERMS` (the draw recorded the text's box).
        if hit.is_none() && matches!(self.subscreen, SubScreen::Terms { .. }) {
            let [x1, y1, x2, y2] = self.terms_link.get();
            if x1 <= x && x <= x2 && y1 <= y && y <= y2 {
                return Outcome::OpenUri(REALMS_TERMS_URL.to_owned());
            }
        }
        match hit {
            Some(1) => self.play_selected(),
            Some(2) => Outcome::Back,
            Some(10) => {
                if let Some(server) = self.selected_server().cloned() {
                    self.configure_changed = false;
                    self.subscreen = SubScreen::Configure {
                        server,
                        tab: ConfigureTab::Worlds,
                        subscription: None,
                        subscription_job: None,
                        detail: None,
                        detail_job: None,
                        deleting: None,
                        switching_slot: None,
                        member_job: None,
                        settings: None,
                        players_scroll: crate::ui::Scroll::default(),
                        tier: None,
                        tier_job: None,
                        regions: None,
                        regions_job: None,
                        saving: None,
                        error: None,
                        job: None,
                    };
                    self.start_configure_subscription();
                    self.start_configure_detail();
                }
                Outcome::None
            }
            Some(11) => {
                // RealmsMainScreen.onRenew: `ConfirmLinkScreen.confirmLink`.
                if let (Some(server), Some(s)) = (self.selected_server().cloned(), session()) {
                    self.open_link(extend_link(&server, s.uuid, true));
                }
                Outcome::None
            }
            Some(12) => {
                self.leave_clicked(session().map(|s| s.uuid));
                Outcome::None
            }
            Some(13) => {
                self.open_pdp();
                Outcome::None
            }
            Some(14) => {
                self.subscreen = SubScreen::JoinCode {
                    code: String::new(),
                    error: None,
                    job: None,
                };
                Outcome::None
            }
            Some(15) => {
                let job = client().map(|c| spawn(move || c.pending_invites()));
                self.subscreen = SubScreen::PendingInvites {
                    invites: None,
                    job,
                    scroll: crate::ui::Scroll::default(),
                    selected: None,
                };
                Outcome::None
            }
            Some(16) => {
                // `RealmsHeader.openNews`: the link, then the read state saved.
                if let Some(link) = self.news_link.clone() {
                    self.news_unread = false;
                    self.write_news_persistence(self.news_link.as_deref(), false);
                    self.open_link(link);
                }
                Outcome::None
            }
            Some(17) => {
                self.refresh();
                Outcome::None
            }
            Some(20) => {
                if let SubScreen::JoinCode { code, error, job } = &mut self.subscreen
                    && job.is_none()
                    && !code.trim().is_empty()
                {
                    match client() {
                        Some(client) => {
                            let code = code.trim().to_owned();
                            *error = None;
                            *job = Some(spawn_request(move || client.redeem_invite_code(&code)));
                        }
                        None => *error = Some(crate::lang::get("horizon.realms.not_signed_in")),
                    }
                }
                Outcome::None
            }
            // `PopupScreen.onClose`'s Cancel: the background screen returns — the
            // configure screen for the questions `RealmsPopups` builds over it, the list
            // for the leave and resource pack questions.
            Some(51) => {
                // The restore question's Cancel returns to the list it asked over.
                let restore = match &self.subscreen {
                    SubScreen::Popup(Popup::RestoreBackup {
                        server, slot_id, ..
                    }) => Some((server.clone(), *slot_id)),
                    _ => None,
                };
                if let Some((server, slot_id)) = restore {
                    self.subscreen = SubScreen::Backups {
                        server,
                        slot_id,
                        backups: None,
                        list_job: None,
                        restore_job: None,
                        download_task: None,
                        selected: None,
                        scroll: crate::ui::Scroll::default(),
                    };
                    self.start_backups();
                    return Outcome::None;
                }
                // The download question's Cancel returns to the list it asked over.
                let download = match &self.subscreen {
                    SubScreen::Popup(Popup::DownloadLatest {
                        server, slot_id, ..
                    }) => Some((server.clone(), *slot_id)),
                    _ => None,
                };
                if let Some((server, slot_id)) = download {
                    self.back_to_backups(server, slot_id);
                    return Outcome::None;
                }
                // The close question returns to the tab with its draft, not to a
                // rebuilt tab: the settings are still the player's unsaved edits.
                let close_world = match &self.subscreen {
                    SubScreen::Popup(Popup::CloseWorld {
                        server,
                        settings,
                        detail,
                        tier,
                    }) => Some((
                        server.clone(),
                        settings.clone(),
                        detail.clone(),
                        tier.clone(),
                    )),
                    _ => None,
                };
                if let Some((server, settings, detail, tier)) = close_world {
                    self.back_to_settings(server, settings, detail, tier);
                    return Outcome::None;
                }
                if let SubScreen::Popup(Popup::Uninvite { parent, .. }) = &self.subscreen {
                    self.subscreen = *parent.clone();
                    return Outcome::None;
                }
                let server = match &self.subscreen {
                    SubScreen::Popup(Popup::Delete(server)) => Some(server.clone()),
                    SubScreen::Popup(Popup::SwitchSlot { server, .. })
                    | SubScreen::Popup(Popup::SwitchEmpty { server, .. }) => Some(server.clone()),
                    _ => None,
                };
                if let Some(server) = server {
                    self.back_to_configure_worlds(server);
                } else {
                    self.back_to_list();
                }
                Outcome::None
            }
            Some(21) | Some(22) | Some(32) | Some(41) | Some(52) => {
                self.back_to_list();
                Outcome::None
            }
            Some(30) => {
                // `RealmsSettingsTab.closeOpenButton`: a close asks first (`RealmsPopups`
                // custom popup), and both answers save the tab before the request.
                let state = match &self.subscreen {
                    SubScreen::Configure {
                        server,
                        tab: ConfigureTab::Settings,
                        settings: Some(draft),
                        detail,
                        tier,
                        ..
                    } => Some((server.clone(), draft.clone(), detail.clone(), tier.clone())),
                    _ => None,
                };
                let Some((server, settings, detail, tier)) = state else {
                    return Outcome::None;
                };
                if server.is_open() {
                    self.subscreen = SubScreen::Popup(Popup::CloseWorld {
                        server,
                        settings,
                        detail,
                        tier,
                    });
                } else {
                    return self.save_then(AfterSave::Open(server.id));
                }
                Outcome::None
            }
            // The configuration screen's tabs (60..=63) and its footer: Play (64).
            // RealmsWorldsTab's Backup button: the backup list.
            Some(170) => {
                if let SubScreen::Configure {
                    server,
                    detail: Some(Ok(detail)),
                    ..
                } = &self.subscreen
                    && let Some(client) = client()
                {
                    let (server, slot_id, id) = (detail.clone(), detail.active_slot, server.id);
                    self.subscreen = SubScreen::Backups {
                        server,
                        slot_id,
                        backups: None,
                        list_job: Some(spawn(move || client.backups_for(id))),
                        restore_job: None,
                        download_task: None,
                        selected: None,
                        scroll: crate::ui::Scroll::default(),
                    };
                }
                Outcome::None
            }
            // RealmsBackupScreen: a row's Changes (210 + 2i) and Restore (211 + 2i).
            Some(btn @ 210..=255) => {
                let picked = match &self.subscreen {
                    SubScreen::Backups {
                        server,
                        slot_id,
                        backups: Some(Ok(list)),
                        restore_job,
                        selected,
                        scroll,
                        ..
                    } => {
                        let row = usize::from((btn - 210) / 2);
                        let restore = (btn - 210) % 2 == 1;
                        list.get(row).cloned().map(|backup| {
                            (
                                server.clone(),
                                *slot_id,
                                backup,
                                restore && restore_job.is_none(),
                                list.clone(),
                                *selected,
                                *scroll,
                            )
                        })
                    }
                    _ => None,
                };
                let Some((server, slot_id, backup, restore, list, selected, list_scroll)) = picked
                else {
                    return Outcome::None;
                };
                if restore && !server.expired {
                    // `restoreClicked`: `RealmsPopups.warningPopupScreen` first.
                    self.subscreen = SubScreen::Popup(Popup::RestoreBackup {
                        server,
                        slot_id,
                        backup,
                        list,
                        selected,
                    });
                } else if !restore {
                    // `Entry.populateChangeList` filled the backup's change list when the
                    // list was built; the info screen reads that, not the metadata.
                    let changes = backup_changes(&list);
                    let row = usize::from((btn - 210) / 2);
                    let mut backup = backup;
                    if let Some(changes) = changes.get(row) {
                        backup.change_list = changes.clone();
                        backup.uploaded_version = changes.contains_key("uploaded");
                    }
                    self.subscreen = SubScreen::BackupInfo {
                        server,
                        slot_id,
                        backup,
                        list,
                        selected,
                        list_scroll,
                        scroll: crate::ui::Scroll::default(),
                    };
                }
                Outcome::None
            }
            Some(190) => {
                self.back_to_worlds_tab();
                Outcome::None
            }
            // `RealmsBackupScreen.downloadClicked`: the info popup, over the list.
            Some(192) => {
                let picked = match &self.subscreen {
                    SubScreen::Backups {
                        server,
                        slot_id,
                        backups: Some(Ok(list)),
                        selected,
                        ..
                    } => Some((server.clone(), *slot_id, list.clone(), *selected)),
                    _ => None,
                };
                if let Some((server, slot_id, list, selected)) = picked {
                    self.subscreen = SubScreen::Popup(Popup::DownloadLatest {
                        server,
                        slot_id,
                        list,
                        selected,
                    });
                }
                Outcome::None
            }
            // `RealmsLongRunningMcoTaskScreen`'s Cancel while a restore or the download's
            // prepare request runs: the task aborts, the Worlds tab returns.
            Some(193) => {
                self.cancel_backup_task();
                Outcome::None
            }
            // `warningAcknowledgePopupScreen`'s OK: the warning was accepted.
            Some(194) => {
                self.download_oversized_ok();
                Outcome::None
            }
            // `RealmsDownloadLatestWorldScreen.onClose`: Cancel stops the download (or Done
            // closes the finished screen); the backup list returns and reads again.
            Some(195) => {
                self.close_download();
                Outcome::None
            }
            Some(191) => {
                self.close_backup_info();
                Outcome::None
            }
            // RealmsWorldsTab's reset/new-world button.
            Some(90) => {
                self.reset_button();
                Outcome::None
            }
            // `RealmsResetWorldScreen.init`'s tiles: Generate New World (70), Upload (71)
            // and the four template groups (72..=75).
            Some(tile @ 70..=75) => {
                if let SubScreen::ResetWorld {
                    server,
                    slot,
                    kind,
                    creation,
                    reset: None,
                    ..
                } = &self.subscreen
                {
                    let (server, slot, kind) = (server.clone(), *slot, *kind);
                    let creation = creation.clone();
                    if tile == 70 {
                        // `RealmsCreateWorldFlow.createWorld`: the title opens its Create
                        // New World screen; the settings come back for the upload.
                        return Outcome::CreateWorld(CreateWorldRequest {
                            server,
                            slot,
                            kind,
                            creation,
                        });
                    }
                    if tile == 71 {
                        self.open_upload_select(server, slot, kind, creation);
                    } else if let Some(group) = TemplateGroup::ALL.get(usize::from(tile - 72)) {
                        self.open_template_list(server, slot, kind, creation, Some(*group));
                    }
                }
                Outcome::None
            }
            // `RealmsTermsScreen.init`: Agree posts the terms, then the join runs again.
            Some(23) => {
                if let SubScreen::Terms { agree, .. } = &mut self.subscreen
                    && agree.is_none()
                    && let Some(client) = client()
                {
                    *agree = Some(spawn(move || client.agree_to_tos()));
                }
                Outcome::None
            }
            // `RealmsTermsScreen.init`: Disagree is the screen that asked.
            Some(24) => {
                if let SubScreen::Terms { last, .. } = &self.subscreen {
                    self.subscreen = *last.clone();
                }
                Outcome::None
            }
            // `RealmsGenericErrorScreen.onClose`: the screen the error interrupted returns.
            Some(91) => {
                if let SubScreen::Error { next, .. } = &self.subscreen {
                    let next = *next.clone();
                    self.restore_after_error(next);
                }
                Outcome::None
            }
            // `RealmsResetWorldScreen.onClose`: the configuration screen.
            Some(76) => {
                if let SubScreen::ResetWorld { server, .. } = &self.subscreen {
                    let server = server.clone();
                    self.back_to_configure_worlds(server);
                }
                Outcome::None
            }
            // `RealmsLongRunningMcoTaskScreen.cancel`: the tasks abort, the screen the
            // tasks were started from returns.
            Some(88) => {
                let server = match &self.subscreen {
                    SubScreen::ResetWorld { server, reset, .. } => {
                        if let Some(task) = reset {
                            task.abort.store(true, Ordering::Relaxed);
                        }
                        Some(server.clone())
                    }
                    SubScreen::TemplateList { server, select, .. } => {
                        if let Some(task) = select {
                            task.abort.store(true, Ordering::Relaxed);
                        }
                        Some(server.clone())
                    }
                    _ => None,
                };
                if let Some(server) = server {
                    self.back_to_configure_worlds(server);
                }
                Outcome::None
            }
            Some(77) => {
                self.select_template();
                Outcome::None
            }
            // `RealmsSelectWorldTemplateScreen.onClose`: `callback.accept(null)`, the reset
            // screen — whose `realmCreationTask` field survives the round trip.
            Some(78) => {
                if let SubScreen::TemplateList {
                    server,
                    slot,
                    kind,
                    creation,
                    group,
                    ..
                } = &self.subscreen
                {
                    let (server, slot, kind, group) = (server.clone(), *slot, *kind, *group);
                    let creation = creation.clone();
                    // `RealmsWorldsTab.switchToMinigame`'s callback sends a cancelled
                    // minigame list back to the configuration screen; the reset screen's
                    // own list returns to the reset screen (`realmCreationTask` kept).
                    if group.is_none() {
                        self.back_to_configure_worlds(server);
                    } else {
                        self.subscreen = SubScreen::ResetWorld {
                            server,
                            slot,
                            kind,
                            creation,
                            templates: None,
                            job: None,
                            reset: None,
                            error: None,
                        };
                    }
                }
                Outcome::None
            }
            // The selected template's trailer and publisher page (`ConfirmLinkScreen`).
            Some(which @ (79 | 92)) => {
                if let SubScreen::TemplateList {
                    templates,
                    selected,
                    ..
                } = &self.subscreen
                    && let Some(template) = selected.and_then(|i| templates.get(i))
                {
                    let link = if which == 79 {
                        template.trailer.clone()
                    } else {
                        template.link.clone()
                    };
                    if let Some(link) = link {
                        self.open_link(link);
                    }
                }
                Outcome::None
            }
            // `RealmsCreateRealmScreen`: Continue goes to the reset screen, whose tasks
            // create the Realm (`showResetWorldScreen`); Back returns to the list.
            Some(42) => {
                if let SubScreen::CreateRealm {
                    server,
                    name,
                    description,
                    ..
                } = &self.subscreen
                    && !name.trim().is_empty()
                {
                    let (server, name, description) = (
                        server.clone(),
                        name.trim().to_owned(),
                        description.trim().to_owned(),
                    );
                    let slot = server.active_slot;
                    self.open_reset_world(
                        server,
                        slot,
                        ResetKind::NewRealm,
                        Some((name, description)),
                    );
                }
                Outcome::None
            }
            Some(43) => {
                self.subscreen = SubScreen::Main;
                Outcome::None
            }
            // `RealmsSelectFileToUploadScreen`'s Upload and Back.
            Some(82) => {
                self.upload_selected();
                Outcome::None
            }
            Some(83) => {
                if let SubScreen::UploadSelect {
                    server,
                    slot,
                    kind,
                    creation,
                    ..
                } = &self.subscreen
                {
                    let (server, slot, kind) = (server.clone(), *slot, *kind);
                    let creation = creation.clone();
                    self.subscreen = SubScreen::ResetWorld {
                        server,
                        slot,
                        kind,
                        creation,
                        templates: None,
                        job: None,
                        reset: None,
                        error: None,
                    };
                }
                Outcome::None
            }
            // `RealmsUploadScreen.onCancel`: the body's reader stops.
            Some(84) => {
                if let SubScreen::Uploading { progress, done, .. } = &self.subscreen
                    && !*done
                {
                    progress.cancel();
                }
                Outcome::None
            }
            // `RealmsUploadScreen.onBack`: the configuration screen.
            Some(85) => {
                if let SubScreen::Uploading { server, .. } = &self.subscreen {
                    let server = server.clone();
                    self.back_to_configure_worlds(server);
                }
                Outcome::None
            }
            // `RealmsCreateWorldFlow`'s `AlertScreen` Cancel: `realmsWorldUpload.cancel()`.
            // The worker's cancelled answer returns to the reset screen (`poll`).
            Some(93) => {
                if let SubScreen::CreateWorldUpload { progress, .. } = &self.subscreen {
                    progress.cancel();
                }
                Outcome::None
            }
            Some(sel @ 60..=63) => {
                if let SubScreen::Configure { server, tab, .. } = &mut self.subscreen
                    && let Some(wanted) = ConfigureTab::ALL.get(usize::from(sel - 60))
                    && wanted.enabled(server.expired)
                {
                    *tab = *wanted;
                }
                Outcome::None
            }
            Some(64) => match &self.subscreen {
                // `RealmsConfigureWorldScreen`'s Play: `onClose()` saves the active tab
                // first, then the join starts.
                SubScreen::Configure { server, .. } => {
                    self.save_then(AfterSave::Play(server.clone()))
                }
                _ => Outcome::None,
            },
            // The subscription tab's own buttons: Delete (expired only, after its question)
            // and Extend.
            Some(65) => {
                if let SubScreen::Configure {
                    server, deleting, ..
                } = &self.subscreen
                    && server.expired
                    && deleting.is_none()
                {
                    let server = server.clone();
                    self.subscreen = SubScreen::Popup(Popup::Delete(server));
                }
                Outcome::None
            }
            Some(67) => {
                if self.players_ready()
                    && let SubScreen::Configure {
                        server,
                        detail: Some(Ok(detail)),
                        ..
                    } = &self.subscreen
                {
                    let invite = SubScreen::Invite {
                        server: server.clone(),
                        players: detail.players.clone(),
                        name: String::new(),
                        job: None,
                        error: None,
                    };
                    self.players_parent =
                        Some(Box::new(std::mem::replace(&mut self.subscreen, invite)));
                }
                Outcome::None
            }
            // RealmsSlotOptionsScreen: the active slot's options.
            Some(94) => {
                if let SubScreen::Configure {
                    server,
                    detail: Some(Ok(detail)),
                    ..
                } = &self.subscreen
                    && let Some(slot) = detail.slots.get(&detail.active_slot)
                {
                    let normal = server.world_type == "NORMAL";
                    // `RealmsWorldOptions.getSlotName`: an empty name reads the slot's
                    // default (or empty for an empty slot).
                    let name = if slot.options.slot_name.is_empty() {
                        if slot.options.empty {
                            crate::lang::get("mco.configure.world.slot.empty")
                        } else {
                            crate::lang::tr(
                                "mco.configure.world.slot",
                                &[&slot.slot_id as &dyn std::fmt::Display],
                            )
                        }
                    } else {
                        slot.options.slot_name.clone()
                    };
                    self.subscreen = SubScreen::SlotOptions {
                        server: server.clone(),
                        slot: slot.clone(),
                        name,
                        difficulty: usize::try_from(slot.options.difficulty)
                            .ok()
                            .filter(|d| *d < DIFFICULTIES.len())
                            .unwrap_or(DIFFICULTY_DEFAULT),
                        game_mode: usize::try_from(slot.options.game_mode)
                            .ok()
                            .filter(|m| *m < GAME_MODES.len())
                            .unwrap_or(GAME_MODE_DEFAULT),
                        force_game_mode: normal && slot.options.force_game_mode,
                        spawn_protection: if normal {
                            slot.options.spawn_protection
                        } else {
                            0
                        },
                        job: None,
                        error: None,
                    };
                }
                Outcome::None
            }
            // RealmsPreferredRegionSelectionScreen.onDone / onClose.
            Some(87) => {
                if let SubScreen::RegionPreference {
                    server,
                    settings,
                    selected,
                    detail,
                    tier,
                    ..
                } = &self.subscreen
                    && let Some((preference, region)) = selected
                {
                    let server = server.clone();
                    let mut settings = settings.clone();
                    settings.preference = *preference;
                    settings.region = region.clone();
                    self.back_to_settings(server, settings, detail.clone(), tier.clone());
                }
                Outcome::None
            }
            Some(86) => {
                if let SubScreen::RegionPreference {
                    server,
                    settings,
                    detail,
                    tier,
                    ..
                } = &self.subscreen
                {
                    let server = server.clone();
                    let settings = settings.clone();
                    self.back_to_settings(server, settings, detail.clone(), tier.clone());
                }
                Outcome::None
            }
            // RealmsSettingsTab.openPreferenceSelector: the region list, then the screen.
            Some(89) => {
                if let SubScreen::Configure {
                    server,
                    settings: Some(draft),
                    regions,
                    detail,
                    tier,
                    ..
                } = &self.subscreen
                {
                    let draft = draft.clone();
                    let server = server.clone();
                    let loaded = matches!(regions, Some(Ok(_)));
                    if loaded {
                        if let SubScreen::Configure {
                            regions: Some(Ok(regions)),
                            ..
                        } = &self.subscreen
                        {
                            let regions = regions.clone();
                            let selected = Some((draft.preference, draft.region.clone()));
                            self.subscreen = SubScreen::RegionPreference {
                                server,
                                settings: draft,
                                regions,
                                selected,
                                scroll: crate::ui::Scroll::default(),
                                detail: detail.clone(),
                                tier: tier.clone(),
                            };
                        }
                    } else if matches!(self.subscreen, SubScreen::Configure { .. }) {
                        // `openPreferenceSelector` while the entry fetch is still running:
                        // the answer opens the list.
                        self.region_screen_requested = true;
                        self.start_configure_regions();
                    }
                }
                Outcome::None
            }
            // RealmsInviteCodesScreen: the Players tab's second button.
            Some(68) => {
                if self.players_ready()
                    && let SubScreen::Configure { server, .. } = &self.subscreen
                {
                    let codes = SubScreen::InviteCodes {
                        server: server.clone(),
                        codes: None,
                        list_job: None,
                        job: None,
                        error: None,
                        selected: None,
                    };
                    self.players_parent =
                        Some(Box::new(std::mem::replace(&mut self.subscreen, codes)));
                    self.start_invite_codes();
                }
                Outcome::None
            }
            // RealmsInviteCodesScreen: Create (160) and Back (161).
            Some(160) => {
                if let SubScreen::InviteCodes { server, job, .. } = &mut self.subscreen
                    && job.is_none()
                    && let Some(client) = client()
                {
                    let id = server.id;
                    *job = Some(spawn_request(move || {
                        client.create_invite_code(id, true, None)
                    }));
                }
                Outcome::None
            }
            Some(161) => {
                self.back_to_players_tab();
                Outcome::None
            }
            // RealmsEditInviteCodeScreen: Active (162), Copy (163), Delete (164), Done
            // (165) and Back (166).
            Some(162) => {
                if let SubScreen::EditCode { active, .. } = &mut self.subscreen {
                    *active = !*active;
                }
                Outcome::None
            }
            Some(163) => {
                if let SubScreen::EditCode { code, .. } = &self.subscreen {
                    return Outcome::Copy(code.code.clone());
                }
                Outcome::None
            }
            Some(164) => {
                if let SubScreen::EditCode { job, code, .. } = &mut self.subscreen
                    && job.is_none()
                    && let Some(client) = client()
                {
                    let code = code.code.clone();
                    *job = Some(spawn_request(move || client.delete_invite_code(&code)));
                }
                Outcome::None
            }
            Some(165) => {
                // `onSave`: unchanged values just close; a changed expiration is resolved
                // against the current date, while an unchanged one keeps the stored date.
                let unchanged = match &self.subscreen {
                    SubScreen::EditCode {
                        code,
                        active,
                        expiration,
                        ..
                    } => {
                        *active == code.enabled
                            && *expiration
                                == code
                                    .expiration_date
                                    .map(closest_expiration)
                                    .unwrap_or(EXPIRATIONS.len() - 1)
                    }
                    _ => false,
                };
                if unchanged {
                    self.back_to_codes();
                    return Outcome::None;
                }
                if let SubScreen::EditCode {
                    server,
                    code,
                    active,
                    expiration,
                    job,
                    ..
                } = &mut self.subscreen
                    && job.is_none()
                    && let Some(client) = client()
                {
                    let (id, code_text) = (server.id, code.code.clone());
                    let (enabled, index, stored) = (*active, *expiration, code.expiration_date);
                    let changed = index
                        != stored
                            .map(closest_expiration)
                            .unwrap_or(EXPIRATIONS.len() - 1);
                    *job = Some(spawn_request(move || {
                        // `resolveExpirationDate`: a changed choice becomes now + its
                        // duration (epoch millis, `Instant.toEpochMilli`); otherwise the
                        // code keeps the date it had.
                        let expiration = if changed {
                            EXPIRATIONS[index.min(EXPIRATIONS.len() - 1)]
                                .1
                                .map(|seconds| {
                                    let now = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .map(|d| d.as_millis() as i64)
                                        .unwrap_or(0);
                                    now + seconds * 1000
                                })
                        } else {
                            stored
                        };
                        client.update_invite_code(id, &code_text, enabled, expiration)
                    }));
                }
                Outcome::None
            }
            Some(166) => {
                // `RealmsEditInviteCodeScreen.onClose`: `parentScreen` is the codes list.
                self.back_to_codes();
                Outcome::None
            }
            // RealmsSlotOptionsScreen: cycle, toggle, Done and Cancel.
            Some(95) => {
                if let SubScreen::SlotOptions {
                    slot, difficulty, ..
                } = &mut self.subscreen
                    && !slot.is_hardcore()
                {
                    *difficulty = (*difficulty + 1) % DIFFICULTIES.len();
                }
                Outcome::None
            }
            Some(96) => {
                if let SubScreen::SlotOptions {
                    slot, game_mode, ..
                } = &mut self.subscreen
                    && !slot.is_hardcore()
                {
                    *game_mode = (*game_mode + 1) % GAME_MODES.len();
                }
                Outcome::None
            }
            Some(97) => {
                if let SubScreen::SlotOptions {
                    server,
                    slot,
                    force_game_mode,
                    ..
                } = &mut self.subscreen
                    && server.world_type == "NORMAL"
                    && !slot.is_hardcore()
                {
                    *force_game_mode = !*force_game_mode;
                }
                Outcome::None
            }
            Some(98) => {
                self.save_slot_options();
                Outcome::None
            }
            Some(99) => {
                self.back_to_worlds();
                Outcome::None
            }
            // RealmsInviteScreen: Invite (80) and Back (81).
            Some(80) => {
                self.invite_clicked();
                Outcome::None
            }
            Some(81) => {
                self.back_to_players();
                Outcome::None
            }
            Some(66) => {
                // RealmsSubscriptionTab's extend: `ConfirmLinkScreen.confirmLinkNow`.
                let link = match (&self.subscreen, session()) {
                    (SubScreen::Configure { server, .. }, Some(s)) => {
                        Some(extend_link(server, s.uuid, false))
                    }
                    _ => None,
                };
                if let Some(link) = link {
                    self.open_link(link);
                }
                Outcome::None
            }
            Some(40) => {
                // RealmsPdpScreen's footer: Try for Free (START_REALMS_TRIAL) when a
                // trial is available, else Buy (BUY_REALMS).
                let on_trial = matches!(&self.subscreen, SubScreen::AddRealm { trial: true, .. });
                self.open_link(if on_trial {
                    "https://aka.ms/startjavarealmstrial".to_owned()
                } else {
                    BUY_REALMS.to_owned()
                });
                Outcome::None
            }
            Some(50) => self.popup_continue(),
            // `ConfirmLinkScreen.addButtons`: Open in Browser, Copy to Clipboard, Cancel.
            Some(53) => self.popup_continue(),
            Some(54) => self.popup_copy(),
            Some(55) => self.popup_cancel(),
            // `PopupScreen`: OK and the InfoPopup's URL button.
            Some(56) => self.notice_ok(),
            Some(57) => self.notice_url(),
            // RealmsInviteCodesScreen: Copy, Delete and Edit act on the selected row.
            Some(180) => {
                if let SubScreen::InviteCodes {
                    codes: Some(Ok(list)),
                    selected,
                    ..
                } = &self.subscreen
                    && let Some(code) = selected.and_then(|i| list.get(i))
                {
                    return Outcome::Copy(code.code.clone());
                }
                Outcome::None
            }
            Some(181) => {
                if let SubScreen::InviteCodes {
                    codes: Some(Ok(list)),
                    selected,
                    job,
                    ..
                } = &mut self.subscreen
                    && job.is_none()
                    && let Some(code) = selected.and_then(|i| list.get(i))
                    && let Some(client) = client()
                {
                    let code = code.code.clone();
                    *job = Some(spawn_request(move || client.delete_invite_code(&code)));
                }
                Outcome::None
            }
            Some(182) => {
                if let SubScreen::InviteCodes {
                    codes: Some(Ok(list)),
                    selected,
                    ..
                } = &self.subscreen
                    && let Some(code) = selected.and_then(|i| list.get(i).cloned())
                {
                    let expiration = code
                        .expiration_date
                        .map(closest_expiration)
                        .unwrap_or(EXPIRATIONS.len() - 1);
                    let active = code.enabled;
                    if let SubScreen::InviteCodes { server, .. } = &self.subscreen {
                        let server = server.clone();
                        self.subscreen = SubScreen::EditCode {
                            server,
                            code,
                            active,
                            expiration,
                            job: None,
                            error: None,
                        };
                    }
                }
                Outcome::None
            }
            Some(btn @ 100..=200) => {
                // Pending invites and invite codes use these page-local button IDs.
                enum Row {
                    Nothing,
                    Pending(bool, String),
                    Copy(String),
                    Edit(InviteCode),
                    DeleteCode(String),
                }
                let row = match &self.subscreen {
                    SubScreen::PendingInvites { invites, job, .. } if job.is_none() => {
                        match invites.as_ref().and_then(|i| i.as_ref().ok()) {
                            Some(list) => match list.get(usize::from((btn - 100) / 2)) {
                                Some(invite) => {
                                    Row::Pending((btn - 100) % 2 == 0, invite.invitation_id.clone())
                                }
                                None => Row::Nothing,
                            },
                            None => Row::Nothing,
                        }
                    }
                    SubScreen::InviteCodes {
                        codes: Some(Ok(list)),
                        job,
                        ..
                    } => {
                        let index = usize::from((btn - 130) / 3);
                        let which = (btn - 130) % 3;
                        match list.get(index) {
                            Some(code) if which == 0 => Row::Copy(code.code.clone()),
                            Some(code) if which == 1 => Row::Edit(code.clone()),
                            Some(code) if job.is_none() => Row::DeleteCode(code.code.clone()),
                            _ => Row::Nothing,
                        }
                    }
                    _ => Row::Nothing,
                };
                match row {
                    Row::Nothing => {}
                    Row::Pending(accept, id) => {
                        if let SubScreen::PendingInvites { job, .. } = &mut self.subscreen
                            && job.is_none()
                            && let Some(client) = client()
                        {
                            *job = Some(spawn(move || {
                                let done = if accept {
                                    client.accept_invite(&id)
                                } else {
                                    client.reject_invite(&id)
                                };
                                done.and_then(|()| client.pending_invites())
                            }));
                        }
                    }
                    Row::Copy(code) => return Outcome::Copy(code),
                    Row::Edit(code) => {
                        if let SubScreen::InviteCodes { server, .. } = &self.subscreen {
                            let server = server.clone();
                            let expiration = code
                                .expiration_date
                                .map(closest_expiration)
                                .unwrap_or(EXPIRATIONS.len() - 1);
                            let active = code.enabled;
                            self.subscreen = SubScreen::EditCode {
                                server,
                                code,
                                active,
                                expiration,
                                job: None,
                                error: None,
                            };
                        }
                    }
                    Row::DeleteCode(code) => {
                        if let SubScreen::InviteCodes { job, .. } = &mut self.subscreen
                            && job.is_none()
                            && let Some(client) = client()
                        {
                            *job = Some(spawn_request(move || client.delete_invite_code(&code)));
                        }
                    }
                }
                Outcome::None
            }
            // The tab bar draws its own tabs (`MenuTabBar`), so a click there carries no
            // button id: the tab bar's geometry decides.
            // Clicks that miss every button: the tab bar, the screens' drawn fields and
            // lists (the Configure guard covers its tab bar; the others their rows).
            None if matches!(
                self.subscreen,
                SubScreen::Configure { .. }
                    | SubScreen::RegionPreference { .. }
                    | SubScreen::EditCode { .. }
                    | SubScreen::SlotOptions { .. }
                    | SubScreen::CreateRealm { .. }
                    | SubScreen::InviteCodes { .. }
            ) =>
            {
                let (bar_x, tab_w) = tab_geometry(w);
                if y < TAB_HEIGHT && x >= bar_x {
                    let index = ((x - bar_x) / tab_w).floor() as usize;
                    let current = match &self.subscreen {
                        SubScreen::Configure { tab, .. } => Some(*tab),
                        _ => None,
                    };
                    if let (Some(current), Some(wanted)) = (current, ConfigureTab::ALL.get(index))
                        && *wanted != current
                        && current == ConfigureTab::Settings
                    {
                        self.save_settings_tab();
                    }
                    if let SubScreen::Configure {
                        server,
                        tab,
                        settings,
                        tier,
                        ..
                    } = &mut self.subscreen
                        && let Some(wanted) = ConfigureTab::ALL.get(index)
                        && wanted.enabled(server.expired)
                    {
                        // `onSelected` → `updateData`: the tab refills its fields from
                        // the Realm each time it is opened, discarding a stale draft.
                        if *wanted == ConfigureTab::Settings {
                            *settings = Some(SettingsDraft::for_tab(server, tier.as_ref()));
                        }
                        *tab = *wanted;
                    }
                    return Outcome::None;
                }
                // RealmsSettingsTab's two fields: the click moves the caret between them.
                // The two distance sliders: a press on the track starts
                // `AbstractSliderButton`'s drag and snaps the value into the range.
                if let SubScreen::Configure {
                    tab: ConfigureTab::Settings,
                    settings: Some(draft),
                    tier,
                    ..
                } = &mut self.subscreen
                {
                    let (rows, content_h) = settings_rows(matches!(tier, Some(Ok(_))));
                    let top = settings_column_top(h, content_h);
                    let max_scroll = (content_h - (h - 24.0 - 33.0)).max(0.0);
                    let scroll = self.settings_scroll.amount.min(max_scroll);
                    let left = (w / 2.0).floor() - 106.0;
                    // `ScrollableLayout`'s scrollbar (4 past the 212-wide column, 6 wide).
                    if self
                        .settings_scroll
                        .press((x, y), left + 224.0, 24.0, h - 33.0, content_h)
                    {
                        return Outcome::None;
                    }
                    let widget_y = |row: usize| {
                        top + rows[row]
                            + SETTINGS_CELL_PADDING
                            + SETTINGS_LABEL_HEIGHT
                            + SETTINGS_LABEL_SPACING
                            - scroll
                    };
                    if (left..left + 212.0).contains(&x) {
                        if (widget_y(0)..widget_y(0) + 20.0).contains(&y) {
                            draft.on_description = false;
                            return Outcome::None;
                        }
                        if (widget_y(1)..widget_y(1) + 20.0).contains(&y) {
                            draft.on_description = true;
                            return Outcome::None;
                        }
                    }
                    if let Some(Ok(config)) = tier.as_ref() {
                        // `OptionInstance`'s slider: the value snaps into the range.
                        let bands = [
                            (
                                config.render_distance.as_ref(),
                                widget_y(2),
                                &mut draft.render_distance,
                            ),
                            (
                                config.sim_distance.as_ref(),
                                widget_y(3),
                                &mut draft.simulation_distance,
                            ),
                        ];
                        for (which, (range, slider_y, picked)) in bands.into_iter().enumerate() {
                            let (Some(range), Some(picked)) = (range, picked) else {
                                continue;
                            };
                            if (slider_y..slider_y + 20.0).contains(&y)
                                && (left..left + 212.0).contains(&x)
                            {
                                *picked =
                                    range.from_slider(crate::ui::slider_value(left, 212.0, x));
                                self.settings_slider = Some(which);
                                return Outcome::None;
                            }
                        }
                    }
                }
                // `RealmsInviteCodesScreen`: a row takes the selection (`Entry
                // .mouseClicked`), 28 high from the contents' top.
                if let SubScreen::InviteCodes {
                    codes, selected, ..
                } = &mut self.subscreen
                    && let Some(Ok(list)) = codes
                {
                    let top = 33.0;
                    let rx = ((w - 308.0) / 2.0).floor();
                    if x >= rx && x < rx + 308.0 && y >= top {
                        let row = ((y - top - 2.0) / 28.0).floor() as usize;
                        *selected = (row < list.len()).then_some(row);
                    }
                    return Outcome::None;
                }
                // RealmsCreateRealmScreen's two fields: the click moves the caret.
                if let SubScreen::CreateRealm { on_description, .. } = &mut self.subscreen {
                    let left = (w / 2.0).floor() - 105.0;
                    let content_y = (h - 107.0).min(63.0);
                    if (left..left + 210.0).contains(&x) {
                        if (content_y + 13.0..content_y + 33.0).contains(&y) {
                            *on_description = false;
                            return Outcome::None;
                        }
                        if (content_y + 54.0..content_y + 74.0).contains(&y) {
                            *on_description = true;
                            return Outcome::None;
                        }
                    }
                }
                // `RealmsPreferredRegionSelectionScreen`: a row is the preference (the
                // region rows are MANUAL + that region); a double click plays it down
                // (`Entry.mouseClicked`'s `playDownSound` + `onDone`).
                if let SubScreen::RegionPreference {
                    regions,
                    selected,
                    scroll,
                    ..
                } = &mut self.subscreen
                {
                    let rows = region_rows(regions);
                    // The list is 33..h-33, its first entry at 35.
                    let top = 35.0;
                    let row = ((y - top + scroll.amount) / 16.0).floor() as usize;
                    let mut double = false;
                    if y >= top
                        && let Some(pick) = rows.get(row)
                    {
                        let now = SystemTime::now();
                        double = matches!(self.last_click, Some((last, at)) if last == row
                            && now.duration_since(at).is_ok_and(|d| d.as_millis() < 250));
                        self.last_click = Some((row, now));
                        *selected = Some(pick.clone());
                    }
                    if double {
                        return self.click(Some(87), x, y, (w, h));
                    }
                    return Outcome::None;
                }
                if let SubScreen::EditCode {
                    active,
                    expiration,
                    job,
                    ..
                } = &mut self.subscreen
                    && *active
                    && job.is_none()
                {
                    let left = (w / 2.0).floor() - 154.0;
                    if (93.0..113.0).contains(&y) && (left..left + 308.0).contains(&x) {
                        let value = crate::ui::slider_value(left, 308.0, x);
                        *expiration = (value * (EXPIRATIONS.len() - 1) as f32).round() as usize;
                        self.other_slider = Some(2);
                        return Outcome::None;
                    }
                }
                // RealmsSlotOptionsScreen's spawn-protection slider: a click on the track
                // sets the value (there is no drag event on this screen yet).
                if let SubScreen::SlotOptions {
                    server,
                    spawn_protection,
                    ..
                } = &mut self.subscreen
                    && server.world_type == "NORMAL"
                {
                    // The 150-wide slider in the right column at content top + 69
                    // (58-tall header with the warning, 33 without).
                    let warning = matches!(
                        server.world_type.as_str(),
                        "ADVENTUREMAP" | "INSPIRATION" | "EXPERIENCE"
                    );
                    let top = if warning { 88.0 } else { 63.0 } + 69.0;
                    let (sx, sw) = (((w / 2.0).floor()) + 4.0, 150.0);
                    if (top..top + 20.0).contains(&y) && (sx..sx + sw).contains(&x) {
                        let value = crate::ui::slider_value(sx, sw, x);
                        *spawn_protection = (value * 16.0).round() as i32;
                        self.other_slider = Some(1);
                        return Outcome::None;
                    }
                }
                // RealmsWorldsTab's slot buttons (`createSlotButton`): `getAction` leaves the
                // active slot and, on an expired Realm, an empty one inert.
                let switch = match &self.subscreen {
                    SubScreen::Configure {
                        server,
                        tab: ConfigureTab::Worlds,
                        detail: Some(Ok(detail)),
                        ..
                    } => {
                        // The same 80/50 geometry the draw uses.
                        let x0 = ((w - 278.0) / 2.0).floor();
                        let y0 = 24.0 + ((h - 57.0 - 176.0) / 6.0).trunc();
                        let big = if detail.world_type == "MINIGAME" {
                            4
                        } else {
                            detail.active_slot
                        };
                        let mut bx = x0;
                        let mut hit = None;
                        for slot in 1..=4 {
                            let active = slot == big;
                            let size = if active { 80.0 } else { 50.0 };
                            let by = if active { y0 } else { y0 + 30.0 };
                            // `RealmsWorldSlotButton.State`: slot 4 is the minigame, empty
                            // while the Realm has none; the other slots read their options.
                            let (empty, minigame) = if slot == 4 {
                                (server.minigame_id.is_none_or(|id| id == -1), true)
                            } else {
                                (
                                    detail
                                        .slots
                                        .get(&slot)
                                        .is_none_or(|entry| entry.options.empty),
                                    false,
                                )
                            };
                            if !active
                                && !(empty && server.expired)
                                && (bx..bx + size).contains(&x)
                                && (by..by + size).contains(&y)
                            {
                                hit = Some((server.clone(), slot, minigame, empty));
                            }
                            bx += size + 16.0;
                        }
                        hit
                    }
                    _ => None,
                };
                if let Some((server, slot, minigame, empty)) = switch {
                    if minigame {
                        // `RealmsWorldsTab.switchToMinigame`: the minigame template list.
                        let active = server.active_slot;
                        self.open_template_list(server, active, ResetKind::Reset, None, None);
                    } else if empty {
                        // `RealmsWorldsTab.switchToEmptySlot`'s question, then
                        // `RealmsResetWorldScreen.forEmptySlot`.
                        self.subscreen = SubScreen::Popup(Popup::SwitchEmpty { server, slot });
                    } else {
                        // `RealmsWorldsTab.switchToFullSlot`'s question, then the switch.
                        self.subscreen = SubScreen::Popup(Popup::SwitchSlot { server, slot });
                    }
                }
                Outcome::None
            }
            _ => self.click_list(x, y, (w, h)),
        }
    }
}
