use super::*;

impl Screen {
    /// `RealmsBackupScreen.fetchRealmsBackups`: the list reads again.
    pub(super) fn start_backups(&mut self) {
        let SubScreen::Backups {
            server, list_job, ..
        } = &mut self.subscreen
        else {
            return;
        };
        if list_job.is_some() {
            return;
        }
        if let Some(client) = client() {
            let id = server.id;
            *list_job = Some(spawn(move || client.backups_for(id)));
        }
    }

    /// `RestoreTask`: the restore on a worker; the Worlds tab returns when it is done.
    pub(super) fn start_restore(&mut self, server: RealmServer, slot_id: i32, backup: Backup) {
        let Some(client) = client() else {
            return;
        };
        let abort = Arc::new(AtomicBool::new(false));
        let job = {
            let abort = Arc::clone(&abort);
            let realm_id = server.id;
            let backup_id = backup.backup_id;
            spawn(move || {
                // `RestoreTask.run`: up to 25 tries, the service's `Retry-After` between
                // them, `pause(1L)` before the screen the restore started from returns.
                for _ in 0..25 {
                    if abort.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    match client.restore_world(realm_id, &backup_id) {
                        Ok(()) => {
                            thread::sleep(Duration::from_secs(1));
                            return Ok(());
                        }
                        Err(RealmsError::Retry(seconds)) => {
                            thread::sleep(Duration::from_secs(seconds));
                        }
                        Err(e) => return Err(e),
                    }
                }
                // Vanilla's loop just ends here; report the busy service instead of
                // leaving the task screen up forever.
                Err(RealmsError::Timeout)
            })
        };
        self.subscreen = SubScreen::Backups {
            server,
            slot_id,
            backups: None,
            list_job: None,
            restore_job: Some(RestoreTask { job, abort }),
            download_task: None,
            selected: None,
            scroll: crate::ui::Scroll::default(),
        };
    }

    /// Return to the same selection and scroll position without fetching the list again.
    pub(super) fn close_backup_info(&mut self) {
        if let SubScreen::BackupInfo {
            server,
            slot_id,
            list,
            selected,
            list_scroll,
            ..
        } = &mut self.subscreen
        {
            self.subscreen = SubScreen::Backups {
                server: server.clone(),
                slot_id: *slot_id,
                backups: Some(Ok(std::mem::take(list))),
                list_job: None,
                restore_job: None,
                download_task: None,
                selected: *selected,
                scroll: *list_scroll,
            };
        }
    }

    pub(super) fn cancel_backup_task(&mut self) {
        match &self.subscreen {
            SubScreen::Backups {
                restore_job: Some(task),
                ..
            } => task.abort.store(true, Ordering::Relaxed),
            SubScreen::Backups {
                download_task: Some(task),
                ..
            } => task.abort.store(true, Ordering::Relaxed),
            _ => {}
        }
        self.back_to_worlds_tab();
    }

    /// `RealmsBackupScreen.onClose`: back to the Worlds tab.
    pub(super) fn back_to_worlds_tab(&mut self) {
        let server = match &self.subscreen {
            SubScreen::Backups { server, .. } | SubScreen::BackupInfo { server, .. } => {
                server.clone()
            }
            _ => return,
        };
        self.back_to_configure_worlds(server);
    }

    /// `RealmsBackupScreen.downloadClicked`'s `downloadName`: the Realm's name and its
    /// active slot's name (`Objects.requireNonNullElse(name, "") + " (" + getSlotName + ")"`).
    pub(super) fn download_name(server: &RealmServer) -> String {
        let slot = server.active_slot;
        match server.slots.get(&slot) {
            Some(slot_data) => format!("{} ({})", server.name, slot_name(&slot_data.options, slot)),
            // The detail answer carries the slots; without it only the Realm's name.
            None => server.name.clone(),
        }
    }

    /// `DownloadTask`: `RealmsClient.requestDownloadInfo` up to 25 times, waiting the
    /// service's `Retry-After` between tries (`LongRunningTask.pause`); the task screen
    /// shows `mco.download.preparing` until the links are in.
    pub(super) fn start_download_task(&mut self, server: RealmServer, slot_id: i32) {
        let Some(client) = client() else {
            return;
        };
        let abort = Arc::new(AtomicBool::new(false));
        let job = {
            let abort = Arc::clone(&abort);
            let realm_id = server.id;
            spawn(move || {
                for _ in 0..25 {
                    if abort.load(Ordering::Relaxed) {
                        return Ok(WorldDownload::default());
                    }
                    match client.request_download_info(realm_id, slot_id) {
                        Ok(download) => {
                            // `DownloadTask.run`'s `pause(1L)` before the screen change.
                            thread::sleep(Duration::from_secs(1));
                            if abort.load(Ordering::Relaxed) {
                                return Ok(WorldDownload::default());
                            }
                            return Ok(download);
                        }
                        Err(RealmsError::Retry(seconds)) => {
                            thread::sleep(Duration::from_secs(seconds.min(60)));
                        }
                        Err(e) => return Err(e),
                    }
                }
                // Vanilla's loop just ends here; the task screen would stay up forever.
                Err(RealmsError::Timeout)
            })
        };
        if let SubScreen::Backups { download_task, .. } = &mut self.subscreen {
            *download_task = Some(DownloadTask { job, abort });
        }
    }

    /// `RealmsDownloadLatestWorldScreen.downloadSave`: `FileDownload` on a worker.
    pub(super) fn start_download(
        &mut self,
        download: WorldDownload,
        world_name: String,
        progress: Arc<download::DownloadProgress>,
    ) {
        let Some(saves) = self.saves.clone() else {
            if let SubScreen::DownloadLatest { error, done, .. } = &mut self.subscreen {
                *error = Some(download::DownloadError::Failed(
                    "the game has no saves folder".into(),
                ));
                *done = true;
            }
            return;
        };
        let job =
            spawn(move || download::download_world(&download, &world_name, &saves, &progress));
        if let SubScreen::DownloadLatest { job: slot, .. } = &mut self.subscreen {
            *slot = Some(job);
        }
    }

    pub(super) fn close_download(&mut self) {
        if let SubScreen::DownloadLatest {
            server,
            slot_id,
            progress,
            ..
        } = &self.subscreen
        {
            progress.cancel();
            let (server, slot_id) = (server.clone(), *slot_id);
            self.back_to_backups(server, slot_id);
        }
    }

    /// `RealmsBackupScreen` again: every download screen's `lastScreen`, re-initialised so
    /// the list reads again (`Gui.setScreen` calls `init`).
    pub(super) fn back_to_backups(&mut self, server: RealmServer, slot_id: i32) {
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
    }

    /// `warningAcknowledgePopupScreen`'s OK: `setScreen(this)`, then `downloadSave`.
    pub(super) fn download_oversized_ok(&mut self) {
        let SubScreen::Popup(Popup::DownloadOversized {
            server,
            slot_id,
            download,
            world_name,
            started,
        }) = &self.subscreen
        else {
            return;
        };
        let (server, slot_id, download, world_name, started) = (
            server.clone(),
            *slot_id,
            download.clone(),
            world_name.clone(),
            *started,
        );
        let progress = Arc::new(download::DownloadProgress::default());
        self.subscreen = SubScreen::DownloadLatest {
            server,
            slot_id,
            download: download.clone(),
            world_name: world_name.clone(),
            size_job: None,
            progress: Arc::clone(&progress),
            job: None,
            error: None,
            done: false,
            started,
            speed: std::cell::Cell::new((0, Instant::now(), 0)),
        };
        self.start_download(download, world_name, progress);
    }
}
