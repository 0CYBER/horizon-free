use super::*;

impl Screen {
    /// The active `FrameButton` hitbox, shared by dispatch and click feedback.
    pub(crate) fn reset_tile_at(&self, x: f32, y: f32, (w, h): (f32, f32)) -> Option<usize> {
        if !matches!(self.subscreen, SubScreen::ResetWorld { reset: None, .. }) {
            return None;
        }
        (0..6).find(|&i| {
            let (tx, ty) = reset_tile((w / 2.0).floor(), reset_content_y(h), i);
            crate::ui::hovered((x, y), tx, ty, 60.0, 69.0)
        })
    }

    /// `RealmsMainScreen.leaveClicked`: someone else's Realm only, and only the question:
    /// nothing is sent until Continue.
    pub(super) fn leave_clicked(&mut self, me: Option<u128>) {
        if let Some(server) = self.selected_server().cloned()
            && let Some(me) = me
            && !server.owned_by(me)
        {
            self.subscreen = SubScreen::Popup(Popup::Leave(server));
        }
    }

    /// `ConfirmLinkScreen.confirmLink`'s press: the confirm, over the screen that asked.
    pub(super) fn open_link(&mut self, url: String) {
        // `ConfirmLinkScreen.confirmLink`: no link, no question. An empty URI would be
        // handed to the desktop's opener, which opens the game directory.
        if url.trim().is_empty() {
            return;
        }
        let parent = self.subscreen.clone();
        self.subscreen = SubScreen::Popup(Popup::OpenLink {
            url,
            parent: Box::new(parent),
            open_parent: None,
        });
    }

    /// `ConfirmLinkScreen`'s copy button: the link to the clipboard, then the parent screen.
    pub(super) fn popup_copy(&mut self) -> Outcome {
        let SubScreen::Popup(Popup::OpenLink { url, parent, .. }) = &self.subscreen else {
            return Outcome::None;
        };
        let (url, parent) = (url.clone(), parent.clone());
        self.subscreen = *parent;
        Outcome::Copy(url)
    }

    /// `ConfirmLinkScreen`'s no button: back to the screen that asked.
    pub(super) fn popup_cancel(&mut self) -> Outcome {
        let SubScreen::Popup(Popup::OpenLink { parent, .. }) = &self.subscreen else {
            return Outcome::None;
        };
        self.subscreen = *parent.clone();
        Outcome::None
    }

    /// `RealmsMainScreen`'s notifications answer: the first `InfoPopup` with a translated
    /// title opens its `PopupScreen` over the list, marked seen (`buildScreen`).
    pub(super) fn show_info_popup(&mut self) {
        if !matches!(self.subscreen, SubScreen::Main) {
            return;
        }
        let Some((uuid, title, message, image, url)) = self.notifications.iter().find_map(|n| {
            if n.kind != "infoPopup" {
                return None;
            }
            let title = n.info_title()?;
            Some((
                n.uuid.clone(),
                title,
                n.info_message(),
                n.image.clone(),
                n.info_url_button(),
            ))
        }) else {
            return;
        };
        if !self.handled_seen.contains(&uuid) {
            self.handled_seen.push(uuid.clone());
            if let Some(client) = client() {
                let seen = uuid.clone();
                spawn(move || client.notifications_seen(std::slice::from_ref(&seen)));
            }
        }
        self.subscreen = SubScreen::Popup(Popup::Notice {
            uuid,
            title,
            message,
            image,
            url,
        });
    }

    /// `PopupScreen`'s OK: `onClose` dismisses the notification and shows the list again.
    pub(super) fn notice_ok(&mut self) -> Outcome {
        if let SubScreen::Popup(Popup::Notice { uuid, .. }) = &self.subscreen {
            let uuid = uuid.clone();
            self.dismiss_notification(&uuid);
        }
        self.subscreen = SubScreen::Main;
        Outcome::None
    }

    /// `InfoPopup`'s URL button: the notification is dismissed, the link asked about with
    /// the notice under the confirm and the list behind a yes.
    pub(super) fn notice_url(&mut self) -> Outcome {
        let SubScreen::Popup(Popup::Notice {
            uuid,
            url: Some((url, _)),
            ..
        }) = &self.subscreen
        else {
            return Outcome::None;
        };
        let (uuid, url) = (uuid.clone(), url.clone());
        self.dismiss_notification(&uuid);
        let notice = self.subscreen.clone();
        self.subscreen = SubScreen::Popup(Popup::OpenLink {
            url,
            parent: Box::new(notice),
            open_parent: Some(Box::new(SubScreen::Main)),
        });
        Outcome::None
    }

    /// Continue in a popup.
    pub(super) fn popup_continue(&mut self) -> Outcome {
        let SubScreen::Popup(popup) = &self.subscreen else {
            return Outcome::None;
        };
        let popup = popup.clone();
        if let Popup::OpenLink {
            url,
            parent,
            open_parent,
        } = &popup
        {
            // `ConfirmLinkScreen`: yes opens the page and returns to the screen that asked.
            self.subscreen = open_parent
                .clone()
                .unwrap_or_else(|| parent.clone())
                .as_ref()
                .clone();
            return Outcome::OpenUri(url.clone());
        }
        // `RealmsBackupScreen.Entry.restoreClicked`: Continue runs `RestoreTask`.
        if let Popup::RestoreBackup {
            server,
            slot_id,
            backup,
            ..
        } = &popup
        {
            let (server, slot_id, backup) = (server.clone(), *slot_id, backup.clone());
            self.start_restore(server, slot_id, backup);
            return Outcome::None;
        }
        // `RealmsBackupScreen.downloadClicked`: Continue runs `DownloadTask` under
        // `RealmsLongRunningMcoTaskScreen`.
        if let Popup::DownloadLatest {
            server,
            slot_id,
            list,
            selected,
        } = &popup
        {
            let (server, slot_id) = (server.clone(), *slot_id);
            self.subscreen = SubScreen::Backups {
                server: server.clone(),
                slot_id,
                backups: Some(Ok(list.clone())),
                list_job: None,
                restore_job: None,
                download_task: None,
                selected: *selected,
                scroll: crate::ui::Scroll::default(),
            };
            self.start_download_task(server, slot_id);
            return Outcome::None;
        }
        // `RealmsSettingsTab`'s close question: Continue saves the tab, then the Realm
        // closes (`if (this.save()) configurationScreen.closeTheWorld()`).
        if let Popup::CloseWorld {
            server,
            settings,
            detail,
            tier,
        } = &popup
        {
            let id = server.id;
            self.back_to_settings(
                server.clone(),
                settings.clone(),
                detail.clone(),
                tier.clone(),
            );
            return self.save_then(AfterSave::Close(id));
        }
        self.subscreen = SubScreen::Main;
        match popup {
            // Answered above; the match needs the shape.
            Popup::OpenLink { .. }
            | Popup::Notice { .. }
            | Popup::CloseWorld { .. }
            | Popup::RestoreBackup { .. }
            | Popup::DownloadLatest { .. }
            // The oversized warning has its own single OK (`download_oversized_ok`).
            | Popup::DownloadOversized { .. } => Outcome::None,
            Popup::Leave(server) => {
                // leaveServer: on a thread, then the list reloads.
                if let Some(client) = client() {
                    let id = server.id;
                    self.leaving = Some(spawn(move || client.uninvite_myself(id)));
                    self.selected = None;
                }
                Outcome::None
            }
            Popup::ResourcePack { pack } => {
                let address = pack.address.clone();
                if let Ok(mut slot) = PENDING_PACK.lock() {
                    *slot = Some(pack);
                }
                Outcome::Connect(address)
            }
            // RealmsWorldsTab.switchToFullSlot, answered: `RealmsClient.switchSlot` on a
            // worker, then the detail reads again.
            Popup::SwitchSlot { server, slot } => {
                let Some(client) = client() else {
                    return Outcome::None;
                };
                // `RealmsWorldsTab.switchToFullSlot`: `stateChanged()`.
                self.configure_changed = true;
                let id = server.id;
                self.subscreen = SubScreen::Configure {
                    server,
                    tab: ConfigureTab::Worlds,
                    subscription: None,
                    subscription_job: None,
                    detail: None,
                    detail_job: None,
                    deleting: None,
                    switching_slot: Some(spawn(move || client.switch_slot(id, slot).map(drop))),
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
                Outcome::None
            }
            // RealmsWorldsTab.switchToEmptySlot, answered: `forEmptySlot`'s reset screen
            // replaces the empty slot's world.
            Popup::SwitchEmpty { server, slot } => {
                self.configure_changed = true;
                self.open_reset_world(server, slot, ResetKind::Empty, None);
                Outcome::None
            }
            // `RealmsPlayersTab.PlayerEntry.uninvite`: remove immediately when confirmed.
            Popup::Uninvite { player, parent } => {
                if let Some(client) = client() {
                    self.confirm_player_removal(&player, *parent, |id, uuid| {
                        let _ = spawn(move || {
                            if let Err(e) = client.uninvite_player(id, &format!("{uuid:032x}")) {
                                log::warn!("Couldn't uninvite Realm player: {}", e.text());
                            }
                        });
                    });
                } else {
                    self.subscreen = *parent;
                }
                Outcome::None
            }
            // RealmsSubscriptionTab.deleteRealm: the question was asked over the
            // configuration screen, so it answers there; the list returns once the
            // Realm is gone.
            Popup::Delete(server) => {
                let Some(client) = client() else {
                    return Outcome::None;
                };
                let id = server.id;
                self.subscreen = SubScreen::Configure {
                    server,
                    tab: ConfigureTab::Subscription,
                    subscription: None,
                    subscription_job: None,
                    detail: None,
                    detail_job: None,
                    deleting: Some(spawn(move || client.delete_realm(id))),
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
                // A failed delete stays here and the tab reads again.
                self.start_configure_subscription();
                self.start_configure_detail();
                Outcome::None
            }
        }
    }
}
