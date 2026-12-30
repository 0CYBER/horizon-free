use super::*;

impl Screen {
    pub fn focused_box(&self, (w, h): (f32, f32)) -> Option<[f32; 4]> {
        match &self.subscreen {
            SubScreen::JoinCode { .. } => {
                // The field sits at the draw's content y + 13 (`AbstractRealmsCodeScreen`'s
                // contentY, min(63, H - 94)); a hard 76 diverged on short windows.
                let content_y = (h - 94.0).min(63.0);
                Some([(w / 2.0).floor() - 100.0, content_y + 13.0, 200.0, 20.0])
            }
            SubScreen::Invite { .. } => Some([(w / 2.0).floor() - 100.0, 76.0, 200.0, 20.0]),
            // `RealmsSelectFileToUploadScreen`: the 200-wide search box at header + 13.
            SubScreen::UploadSelect { .. } => Some([(w / 2.0).floor() - 100.0, 13.0, 200.0, 20.0]),
            SubScreen::CreateRealm { on_description, .. } => {
                let left = (w / 2.0).floor() - 105.0;
                let content_y = (h - 107.0).min(63.0);
                Some(if *on_description {
                    [left, content_y + 54.0, 210.0, 20.0]
                } else {
                    [left, content_y + 13.0, 210.0, 20.0]
                })
            }
            SubScreen::SlotOptions { server, .. } => {
                // The labelled 150-wide name field at content top + 13.
                let warning = matches!(
                    server.world_type.as_str(),
                    "ADVENTUREMAP" | "INSPIRATION" | "EXPERIENCE"
                );
                let content_top = if warning { 88.0 } else { 63.0 };
                Some([(w / 2.0).floor() - 75.0, content_top + 13.0, 150.0, 20.0])
            }
            SubScreen::Configure {
                tab: ConfigureTab::Settings,
                settings: Some(draft),
                tier,
                ..
            } => {
                let left = (w / 2.0).floor() - 106.0;
                let (rows, content_h) = settings_rows(matches!(tier, Some(Ok(_))));
                let top = settings_column_top(h, content_h);
                let max_scroll = (content_h - (h - 24.0 - 33.0)).max(0.0);
                let scroll = self.settings_scroll.amount.min(max_scroll);
                let row = usize::from(draft.on_description);
                Some([
                    left,
                    top + rows[row]
                        + SETTINGS_CELL_PADDING
                        + SETTINGS_LABEL_HEIGHT
                        + SETTINGS_LABEL_SPACING
                        - scroll,
                    212.0,
                    20.0,
                ])
            }
            _ => None,
        }
    }

    pub fn focused_text(&mut self) -> Option<(crate::clipboard::FieldId, &mut String, usize)> {
        match &mut self.subscreen {
            // `RealmsJoinRealmWithCodeScreen`: `setEditable(false)` while validating.
            SubScreen::JoinCode { code, job, .. } => {
                job.is_none().then_some((REALMS_INVITE_CODE, code, 32))
            }
            // `profileName.setEditable(false)` while the invite is in flight.
            SubScreen::Invite { name, job, .. } => {
                job.is_none().then_some((REALMS_PLAYER_NAME, name, 32))
            }
            SubScreen::CreateRealm {
                name,
                description,
                on_description,
                ..
            } => Some(if *on_description {
                (REALMS_CREATE_DESC, description, 32)
            } else {
                (REALMS_CREATE_NAME, name, 32)
            }),
            SubScreen::SlotOptions { name, .. } => Some((REALMS_SLOT_NAME, name, 32)),
            // `RealmsSelectFileToUploadScreen`'s search box (`EditBox` default 32).
            SubScreen::UploadSelect { query, .. } => Some((REALMS_UPLOAD_SEARCH, query, 32)),
            SubScreen::Configure {
                tab: ConfigureTab::Settings,
                settings: Some(draft),
                ..
            } => Some(if draft.on_description {
                (
                    REALMS_SETTINGS_DESC,
                    &mut draft.description,
                    SETTINGS_FIELD_MAX_UNITS,
                )
            } else {
                (
                    REALMS_SETTINGS_NAME,
                    &mut draft.name,
                    SETTINGS_FIELD_MAX_UNITS,
                )
            }),
            _ => None,
        }
    }

    pub fn tab(&mut self) {}

    /// `TabNavigationBar.keyPressed` over the configuration screen's tab bar: with Ctrl
    /// held, a digit picks that tab (clamped to the last, as `Mth.clamp` does) and Tab
    /// steps to the next enabled one, or the previous with Shift. `None` when the key is
    /// not the bar's; otherwise whether a tab changed (the click sound).
    pub fn tab_key(
        &mut self,
        key: winit::keyboard::KeyCode,
        ctrl: bool,
        shift: bool,
    ) -> Option<bool> {
        use winit::keyboard::KeyCode;
        if !ctrl {
            return None;
        }
        let current = match &self.subscreen {
            SubScreen::Configure { tab, .. } => *tab,
            _ => return None,
        };
        let next = match key {
            KeyCode::Digit1 | KeyCode::Numpad1 => Some(0),
            KeyCode::Digit2 | KeyCode::Numpad2 => Some(1),
            KeyCode::Digit3 | KeyCode::Numpad3 => Some(2),
            KeyCode::Digit4 | KeyCode::Numpad4 => Some(3),
            KeyCode::Digit5 | KeyCode::Numpad5 => Some(4),
            KeyCode::Digit6 | KeyCode::Numpad6 => Some(5),
            KeyCode::Digit7 | KeyCode::Numpad7 => Some(6),
            KeyCode::Digit8 | KeyCode::Numpad8 => Some(7),
            KeyCode::Digit9 | KeyCode::Numpad9 => Some(8),
            KeyCode::Digit0 | KeyCode::Numpad0 => Some(9),
            KeyCode::Tab => {
                // `getNextTabIndex`'s cycle: skip the disabled tabs (an expired
                // Realm's settings tab).
                let step = if shift { -1 } else { 1 };
                let expired = match &self.subscreen {
                    SubScreen::Configure { server, .. } => server.expired,
                    _ => false,
                };
                let mut index = ConfigureTab::ALL
                    .iter()
                    .position(|tab| *tab == current)
                    .unwrap_or(0) as isize;
                for _ in 0..ConfigureTab::ALL.len() {
                    index = (index + step).rem_euclid(ConfigureTab::ALL.len() as isize);
                    if ConfigureTab::ALL[index as usize].enabled(expired) {
                        break;
                    }
                }
                Some(index as usize)
            }
            _ => None,
        };
        // `Mth.clamp(tabIndex, 0, this.tabs.size() - 1)`.
        let index = next?.min(ConfigureTab::ALL.len() - 1);
        let wanted = ConfigureTab::ALL[index];
        let expired = match &self.subscreen {
            SubScreen::Configure { server, .. } => server.expired,
            _ => false,
        };
        if !wanted.enabled(expired) || wanted == current {
            return Some(false);
        }
        // `onTabDeselected` saves an active settings tab before the new one opens.
        if current == ConfigureTab::Settings {
            self.save_settings_tab();
        }
        if let SubScreen::Configure {
            server,
            tab,
            settings,
            tier,
            ..
        } = &mut self.subscreen
            && wanted.enabled(server.expired)
        {
            // `RealmsConfigurationTab.onSelected` → `RealmsSettingsTab.updateData`: every
            // selection refills the draft from the service's Realm, not the stale one.
            if wanted == ConfigureTab::Settings {
                *settings = Some(SettingsDraft::for_tab(server, tier.as_ref()));
            }
            *tab = wanted;
            return Some(true);
        }
        Some(false)
    }

    /// `AbstractSliderButton.onDrag`: the settings tab's held distance slider follows the
    /// pointer while the button stays down.
    pub fn drag(&mut self, cursor: (f32, f32), (w, h): (f32, f32)) {
        if self.drag_players(cursor.1, (w, h)) {
            return;
        }
        // `ScrollableLayout`'s held scrollbar (the settings tab's column).
        if self.settings_scroll.held()
            && let SubScreen::Configure {
                tab: ConfigureTab::Settings,
                tier,
                ..
            } = &self.subscreen
        {
            let content = settings_rows(matches!(tier, Some(Ok(_)))).1;
            self.settings_scroll.drag(cursor.1, 24.0, h - 33.0, content);
            return;
        }
        if let Some(slider) = self.other_slider {
            match slider {
                // `RealmsSlotOptionsScreen.SettingsSlider`: 0..16 with step 1.
                1 => {
                    if let SubScreen::SlotOptions {
                        server,
                        spawn_protection,
                        ..
                    } = &mut self.subscreen
                        && server.world_type == "NORMAL"
                    {
                        let x = (w / 2.0).floor() + 4.0;
                        *spawn_protection =
                            (crate::ui::slider_value(x, 150.0, cursor.0) * 16.0).round() as i32;
                    }
                }
                // `RealmsEditInviteCodeScreen.ExpirationSlider`: one choice per step.
                2 => {
                    if let SubScreen::EditCode {
                        active: true,
                        job: None,
                        expiration,
                        ..
                    } = &mut self.subscreen
                    {
                        let left = (w / 2.0).floor() - 154.0;
                        let value = crate::ui::slider_value(left, 308.0, cursor.0);
                        *expiration = (value * (EXPIRATIONS.len() - 1) as f32).round() as usize;
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(which) = self.settings_slider else {
            return;
        };
        let SubScreen::Configure {
            tab: ConfigureTab::Settings,
            settings: Some(draft),
            tier,
            ..
        } = &mut self.subscreen
        else {
            return;
        };
        let Some(Ok(config)) = tier.as_ref() else {
            return;
        };
        let range = match which {
            0 => config.render_distance.as_ref(),
            _ => config.sim_distance.as_ref(),
        };
        let Some(range) = range else {
            return;
        };
        let left = (w / 2.0).floor() - 106.0;
        let value = range.from_slider(crate::ui::slider_value(left, 212.0, cursor.0));
        if which == 0 {
            draft.render_distance = Some(value);
        } else {
            draft.simulation_distance = Some(value);
        }
    }

    /// `AbstractSliderButton.onRelease`: the held slider is let go and its down
    /// sound plays. True when a slider was held, so the caller plays the click
    /// (the settings column's scrollbar release stays silent, as in options).
    pub fn release(&mut self) -> bool {
        let held = self.settings_slider.is_some() || self.other_slider.is_some();
        self.settings_slider = None;
        self.other_slider = None;
        self.settings_scroll.release();
        if let SubScreen::Configure { players_scroll, .. } = &mut self.subscreen {
            players_scroll.release();
        }
        held
    }

    /// Escape: a sub-screen goes back to the list (cancelling a join); the list goes back to
    /// the title (true). The reset screens keep vanilla's parents: the configuration screen
    /// for the reset screen, the reset screen for the two lists.
    pub fn escape(&mut self) -> bool {
        // `RealmsTermsScreen.keyPressed`: Escape is Disagree, the screen that asked returns.
        if let SubScreen::Terms { last, .. } = &self.subscreen {
            self.subscreen = *last.clone();
            return false;
        }
        // `ConfirmLinkScreen`'s no (Escape too) returns to the screen that asked.
        if let SubScreen::Popup(Popup::OpenLink { parent, .. }) = &self.subscreen {
            self.subscreen = *parent.clone();
            return false;
        }
        // `RealmsGenericErrorScreen.onClose`: the screen the error interrupted returns.
        if let SubScreen::Error { next, .. } = &self.subscreen {
            let next = *next.clone();
            self.restore_after_error(next);
            return false;
        }
        // `PopupScreen.onClose`: the notice is dismissed, the list behind it shows.
        if let SubScreen::Popup(Popup::Notice { uuid, .. }) = &self.subscreen {
            let uuid = uuid.clone();
            self.dismiss_notification(&uuid);
            self.subscreen = SubScreen::Main;
            return false;
        }
        // The close question's Escape is its Cancel: back to the settings tab with the
        // draft still in hand.
        if let SubScreen::Popup(Popup::CloseWorld {
            server,
            settings,
            detail,
            tier,
        }) = &self.subscreen
        {
            let (server, settings, detail, tier) = (
                server.clone(),
                settings.clone(),
                detail.clone(),
                tier.clone(),
            );
            self.back_to_settings(server, settings, detail, tier);
            return false;
        }
        // The restore question's Escape is its Cancel: the list reads again.
        if let SubScreen::Popup(Popup::RestoreBackup {
            server, slot_id, ..
        }) = &self.subscreen
        {
            let (server, slot_id) = (server.clone(), *slot_id);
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
            return false;
        }
        // The download question's Escape is its Cancel: the list reads again.
        if let SubScreen::Popup(Popup::DownloadLatest {
            server, slot_id, ..
        }) = &self.subscreen
        {
            let (server, slot_id) = (server.clone(), *slot_id);
            self.back_to_backups(server, slot_id);
            return false;
        }
        // `warningAcknowledgePopupScreen`'s Escape closes back to the download screen,
        // whose `checked` flag then keeps it from downloading (vanilla's own stalemate).
        if let SubScreen::Popup(Popup::DownloadOversized {
            server,
            slot_id,
            download,
            world_name,
            started,
        }) = &self.subscreen
        {
            self.subscreen = SubScreen::DownloadLatest {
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
            };
            return false;
        }
        // `RealmsDownloadLatestWorldScreen.onClose`: Escape cancels the download and the
        // backup list returns.
        if matches!(self.subscreen, SubScreen::DownloadLatest { .. }) {
            self.close_download();
            return false;
        }
        if matches!(self.subscreen, SubScreen::BackupInfo { .. }) {
            self.close_backup_info();
            return false;
        }
        if matches!(self.subscreen, SubScreen::Backups { .. }) {
            self.cancel_backup_task();
            return false;
        }
        // `RealmsEditInviteCodeScreen.onClose`: Back and Escape return to the codes list
        // while the back button is active (no request in flight).
        if matches!(self.subscreen, SubScreen::EditCode { job: None, .. }) {
            self.back_to_codes();
            return false;
        }
        // `PopupScreen.onClose`: the background screen returns. `RealmsPopups` builds the
        // configure screen's questions over it, so they go back there; the leave question
        // (`RealmsMainScreen.leaveClicked`) and the resource pack's (`GetServerDetailsTask`)
        // keep the list they were started from.
        if matches!(
            self.subscreen,
            SubScreen::Invite { .. } | SubScreen::InviteCodes { .. }
        ) {
            self.back_to_players_tab();
            return false;
        }
        if let SubScreen::Popup(Popup::Uninvite { parent, .. }) = &self.subscreen {
            self.subscreen = *parent.clone();
            return false;
        }
        if let SubScreen::Popup(popup) = &self.subscreen {
            let server = match popup {
                Popup::Delete(server) => Some(server.clone()),
                Popup::SwitchSlot { server, .. } | Popup::SwitchEmpty { server, .. } => {
                    Some(server.clone())
                }
                _ => None,
            };
            if let Some(server) = server {
                self.back_to_configure_worlds(server);
                return false;
            }
        }
        enum Escape {
            Title,
            List,
            /// The reset screen rebuilt like `RealmsSelectWorldTemplateScreen.onClose`'s
            /// `callback.accept(null)`: `lastScreen` keeps its `realmCreationTask` field, so
            /// the creation rides along.
            Reset(RealmServer, i32, ResetKind, Option<(String, String)>),
            Configure(RealmServer),
            /// `RealmsLongRunningMcoTaskScreen.cancel`: the tasks abort, the screen the
            /// tasks were started from returns.
            CancelTask(RealmServer),
        }
        let action = match &self.subscreen {
            SubScreen::Main => Escape::Title,
            SubScreen::ResetWorld { server, reset, .. } => {
                if let Some(task) = reset {
                    task.abort.store(true, Ordering::Relaxed);
                    Escape::CancelTask(server.clone())
                } else {
                    Escape::Configure(server.clone())
                }
            }
            SubScreen::TemplateList {
                server,
                slot,
                kind,
                creation,
                group,
                select,
                ..
            } => {
                if let Some(task) = select {
                    // The minigame switch runs in the task screen: Escape cancels it.
                    task.abort.store(true, Ordering::Relaxed);
                    Escape::CancelTask(server.clone())
                } else if group.is_none() {
                    // `RealmsWorldsTab.switchToMinigame`'s callback: the list belongs to
                    // the configuration screen, not to a reset screen.
                    Escape::Configure(server.clone())
                } else {
                    Escape::Reset(server.clone(), *slot, *kind, creation.clone())
                }
            }
            SubScreen::UploadSelect {
                server,
                slot,
                kind,
                creation,
                ..
            } => Escape::Reset(server.clone(), *slot, *kind, creation.clone()),
            SubScreen::Uploading {
                server,
                progress,
                done,
                ..
            } => {
                if *done {
                    Escape::Configure(server.clone())
                } else {
                    // `RealmsUploadScreen.keyPressed`: Escape cancels the body.
                    progress.cancel();
                    return false;
                }
            }
            // `AlertScreen.shouldCloseOnEsc` is false: Escape does nothing while the
            // generated world uploads.
            SubScreen::CreateWorldUpload { .. } => return false,
            _ => Escape::List,
        };
        match action {
            Escape::Title => return true,
            Escape::List => self.back_to_list(),
            Escape::Reset(server, slot, kind, creation) => {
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
            Escape::Configure(server) => self.back_to_configure_worlds(server),
            Escape::CancelTask(server) => self.back_to_configure_worlds(server),
        }
        false
    }

    pub(super) fn back_to_list(&mut self) {
        self.save_settings_tab();
        if let Some((_, aborted)) = self.joining.take() {
            aborted.store(true, Ordering::Relaxed);
        }
        // Retain a settings save still in flight (just started above, or
        // started by a tab switch): replacing the configure screen drops
        // its `saving` consumer, so the poll could never refresh on its
        // completion — and an immediate read could beat the save.
        if let SubScreen::Configure { saving, .. } = &mut self.subscreen
            && let Some(job) = saving.take()
        {
            self.pending_saves.push(job);
            // Closing abandons the action that save was started for: the
            // retained job only refreshes the list when it lands.
            self.after_save = None;
        }
        // `RealmsConfigureWorldScreen.onClose`: `stateChanged` resets the
        // list screen at once; the pending-invites screen's list reloads too
        // (its accept/decline landed service-side). A save that has not
        // landed yet refreshes from `pending_saves` in the poll instead.
        let reload =
            self.configure_changed || matches!(self.subscreen, SubScreen::PendingInvites { .. });
        self.configure_changed = false;
        self.subscreen = SubScreen::Main;
        if reload {
            self.refresh();
        }
    }
}
