use super::*;

impl Screen {
    /// Picks up what the workers finished; called once a frame.
    pub fn poll(&mut self) -> Outcome {
        // `RealmsDataFetcher`'s `DataFetcher.Subscription.tick`: the main list polls its
        // tasks on their own periods while it is the screen showing.
        if matches!(self.subscreen, SubScreen::Main) {
            let now = Instant::now();
            if !matches!(self.state, FetchState::Loading(_))
                && now.duration_since(self.last_list_refresh) >= Duration::from_secs(60)
            {
                self.last_list_refresh = now;
                self.state = match client() {
                    Some(client) => FetchState::Loading(spawn(move || client.list_worlds())),
                    None => FetchState::Unauthenticated,
                };
            }
            if self.pending_invites_job.is_none()
                && now.duration_since(self.last_pending_refresh) >= Duration::from_secs(10)
            {
                self.last_pending_refresh = now;
                self.pending_invites_job =
                    client().map(|client| spawn(move || client.pending_invites()));
                self.live_job = client().map(|client| spawn(move || client.live_players()));
            }
            if self.news_job.is_none()
                && self.notifications_job.is_none()
                && now.duration_since(self.last_news_refresh) >= Duration::from_secs(300)
            {
                self.last_news_refresh = now;
                self.news_job = client().map(|client| spawn(move || client.news_link()));
                self.notifications_job =
                    client().map(|client| spawn(move || client.notifications()));
            }
        }
        let mut open_pdp_if_no_realms = false;
        if let FetchState::Loading(job) = &self.state
            && let Some(result) = take(job)
        {
            self.state = match result {
                // `RealmsServerList.updateServersList` sorts with
                // `McoServerComparator`; `openPdpIfNoRealms` then runs once.
                Ok(mut servers) => {
                    let owner = session().map(|s| s.name.clone());
                    sort_servers(&mut servers, owner.as_deref());
                    if self.redirect_to_pdp {
                        self.redirect_to_pdp = false;
                        open_pdp_if_no_realms =
                            servers.is_empty() && matches!(self.subscreen, SubScreen::Main);
                    }
                    FetchState::Loaded(servers)
                }
                Err(e) => FetchState::Error(e),
            };
        }
        if open_pdp_if_no_realms {
            self.open_pdp();
        }
        if let Some(job) = &self.news_job
            && let Some(result) = take(job)
        {
            self.news_job = None;
            if let Ok(link) = result {
                // `RealmsNewsManager.updateNewsStorage`: a link different from the stored
                // one saves itself as unread; the stored state stays otherwise.
                if link.is_some() && link != self.news_link {
                    self.write_news_persistence(link.as_deref(), true);
                    self.news_link = link;
                    self.news_unread = true;
                }
            }
        }
        if let Some(job) = &self.pending_invites_job
            && let Some(result) = take(job)
        {
            self.pending_invites_job = None;
            if let Ok(list) = result {
                self.pending_invites = list.len() as u32;
            }
        }
        if let Some(job) = &self.trial_job
            && let Some(result) = take(job)
        {
            self.trial_job = None;
            // `RealmsMainScreen.setTrialAvailable`: a failure keeps the last answer.
            if let Ok(available) = result {
                self.trial = available;
            }
        }
        if let Some(job) = &self.live_job
            && let Some(result) = take(job)
        {
            self.live_job = None;
            // `RealmsDataFetcher.liveStatsTask`: a failure keeps the last list.
            if let Ok(players) = result {
                self.live_players = players;
            }
        }
        if let Some(job) = &self.notifications_job
            && let Some(result) = take(job)
        {
            self.notifications_job = None;
            if let Ok(notifications) = result {
                self.notifications = notifications;
                self.mark_notifications_seen();
                self.show_info_popup();
            }
        }
        if let Some(job) = &self.dismiss_job
            && take(job).is_some()
        {
            self.dismiss_job = None;
        }
        if let Some(job) = &self.leaving
            && let Some(result) = take(job)
        {
            self.leaving = None;
            match result {
                Ok(()) => self.refresh(),
                Err(e) => self.state = FetchState::Error(e),
            }
        }
        // Saves that outlived their configure screen: the list is read again
        // so it shows the saved name/description, at once or when the screen
        // that is open now closes. A failure has no screen left to report to.
        let mut landed = false;
        self.pending_saves.retain(|job| match take(job) {
            Some(result) => {
                landed |= result.is_ok();
                false
            }
            None => true,
        });
        if landed {
            if matches!(self.subscreen, SubScreen::Main) {
                self.refresh();
            } else {
                self.configure_changed = true;
            }
        }
        let mut refresh = false;
        let mut refetch_detail = false;
        let mut slot_options_saved = false;
        // `RealmsConfigureWorldScreen.stateChanged` from a finished save,
        // slot change or invite in this poll.
        let mut state_changed = false;
        let mut open_region_screen = false;
        let mut saved_code = false;
        let mut refetch_codes = false;
        let mut back_to_worlds: Option<RealmServer> = None;
        let mut created = false;
        // The settings save finished: a Play or the close toggle continues.
        let mut settings_saved = false;
        // An invite-code fetch failure: `RealmsGenericErrorScreen` over the players tab.
        let mut codes_error: Option<(RealmServer, RealmsError)> = None;
        // `RestoreTask`'s failure: the error screen over the configuration screen.
        let mut restore_error: Option<(RealmServer, RealmsError)> = None;
        // `DownloadTask` answered with the links (`RealmsDownloadLatestWorldScreen`), or
        // with a service error (`RealmsGenericErrorScreen` over the backup list).
        let mut download_ready: Option<(RealmServer, i32, WorldDownload)> = None;
        let mut download_error: Option<(RealmServer, i32, RealmsError)> = None;
        // `checkDownloadSize`'s answer: the oversized warning, or the download itself.
        let mut oversized_warning: Option<(RealmServer, i32, WorldDownload, String, Instant)> =
            None;
        let mut start_download: Option<(WorldDownload, String, Arc<download::DownloadProgress>)> =
            None;
        // `LongRunningTask.error`: a reset or minigame-switch task's failure replaces the
        // screen with the generic error screen.
        let mut task_error: Option<String> = None;
        // `RealmsEditInviteCodeScreen.handleFailure` keeps the edit screen as its next.
        let mut edit_error: Option<(RealmServer, InviteCode, bool, usize, RealmsError)> = None;
        // `RealmsInviteCodesScreen.handleFailure` returns to the loaded codes list.
        let mut codes_action_error: Option<(
            RealmServer,
            Option<Result<Vec<InviteCode>, RealmsError>>,
            Option<usize>,
            RealmsError,
        )> = None;
        // A configure screen's fetch failed: `RealmsConfigureWorldScreen.createErrorScreen`
        // replaces the screen with the generic error screen.
        let mut fetch_error: Option<RealmsError> = None;
        match &mut self.subscreen {
            SubScreen::JoinCode { error, job, .. } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        Ok(()) => {
                            self.subscreen = SubScreen::Main;
                            refresh = true;
                        }
                        Err(_) => {
                            *error = Some(crate::lang::get("mco.selectServer.joinCode.invalid"));
                        }
                    }
                }
            }
            SubScreen::PendingInvites { invites, job, .. } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    *invites = Some(result);
                }
            }
            SubScreen::Configure {
                server,
                subscription,
                subscription_job,
                detail,
                detail_job,
                deleting,
                switching_slot,
                member_job,
                settings,
                tier,
                tier_job,
                regions,
                regions_job,
                saving,
                error,
                job,
                ..
            } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        Ok(()) => {
                            let open = server.is_open();
                            server.state = if open { "CLOSED" } else { "OPEN" }.to_owned();
                            refresh = true;
                        }
                        Err(e) => *error = Some(e.text()),
                    }
                }
                if let Some(result) = subscription_job.as_ref().and_then(take) {
                    *subscription_job = None;
                    // `fetchSubscription`: the failure replaces the screen.
                    if let Err(e) = &result {
                        fetch_error = Some(e.clone());
                    }
                    *subscription = Some(result);
                }
                if let Some(result) = detail_job.as_ref().and_then(take) {
                    *detail_job = None;
                    // `RealmsConfigureWorldScreen.fetchServerData`: the detail *is* the
                    // screen's server copy (its region preference is what the settings
                    // draft starts from; the list's copy does not carry it); the failure
                    // replaces the screen.
                    if let Err(e) = &result {
                        fetch_error = Some(e.clone());
                    }
                    if let Ok(fetched) = &result {
                        *server = fetched.clone();
                    }
                    *detail = Some(result);
                }
                if let Some(result) = tier_job.as_ref().and_then(take) {
                    *tier_job = None;
                    // The tab's sliders take the ranges as they arrived; a draft opened
                    // before the answer gets its initial values now. `fetchTierConfiguration`'s
                    // failure replaces the screen.
                    if let Err(e) = &result {
                        fetch_error = Some(e.clone());
                    }
                    if let Ok(config) = result.as_ref()
                        && let Some(draft) = settings.as_mut()
                        && draft.render_distance.is_none()
                        && draft.simulation_distance.is_none()
                    {
                        draft.set_distances(config);
                    }
                    *tier = Some(result);
                }
                if let Some(result) = switching_slot.as_ref().and_then(take) {
                    *switching_slot = None;
                    match result {
                        Ok(()) => refetch_detail = true,
                        Err(e) => *error = Some(e.text()),
                    }
                }
                if let Some(result) = member_job.as_ref().and_then(take) {
                    *member_job = None;
                    match result {
                        Ok(ops) => {
                            let update = |players: &mut [PlayerInfo]| {
                                for player in players {
                                    player.operator = ops.ops.contains(&player.name);
                                }
                            };
                            update(&mut server.players);
                            if let Some(Ok(detail)) = detail {
                                update(&mut detail.players);
                            }
                        }
                        Err(e) => log::warn!("Couldn't update Realm operators: {}", e.text()),
                    }
                }
                if let Some(result) = regions_job.as_ref().and_then(take) {
                    *regions_job = None;
                    match result {
                        Ok(list) => {
                            *regions = Some(Ok(list));
                            // Only a press on the region button opens the list; the
                            // fetch on entry just fills the tab's data.
                            if self.region_screen_requested {
                                self.region_screen_requested = false;
                                open_region_screen = true;
                            }
                        }
                        // `fetchRegionData`: the failure replaces the screen.
                        Err(e) => fetch_error = Some(e),
                    }
                }
                if let Some(result) = saving.as_ref().and_then(take) {
                    *saving = None;
                    match result {
                        // `saveSettings` updates the screen's own copy and reads again; the
                        // saved distances are the tier's new current ones.
                        Ok(()) => {
                            if let Some(draft) = settings.as_ref() {
                                server.name = draft.name.trim().to_owned();
                                server.motd = Self::saved_description(&draft.description);
                                server.region_selection_preference = Some(draft.preference_dto());
                                if let Some(Ok(config)) = tier.as_mut() {
                                    let update = |range: &mut Option<RealmTierRange>,
                                                  picked: Option<i32>| {
                                        if let (Some(range), Some(picked)) =
                                            (range.as_mut(), picked)
                                        {
                                            range.current = Some(picked);
                                        }
                                    };
                                    update(&mut config.render_distance, draft.render_distance);
                                    update(&mut config.sim_distance, draft.simulation_distance);
                                }
                            }
                            refetch_detail = true;
                            settings_saved = true;
                            state_changed = true;
                        }
                        Err(e) => *error = Some(e.text()),
                    }
                }
                if let Some(result) = deleting.as_ref().and_then(take) {
                    *deleting = None;
                    match result {
                        // The Realm is gone: the list reloads without it.
                        Ok(()) => {
                            self.subscreen = SubScreen::Main;
                            self.selected = None;
                            refresh = true;
                        }
                        Err(e) => *error = Some(e.text()),
                    }
                }
            }
            SubScreen::SlotOptions { job, error, .. } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        // `saveSlotSettings`'s `setScreen(this)`.
                        Ok(()) => {
                            slot_options_saved = true;
                            state_changed = true;
                        }
                        Err(e) => *error = Some(e.text()),
                    }
                }
            }
            SubScreen::Invite { job, error, .. } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        Ok(players) => {
                            state_changed = true;
                            self.back_to_players();
                            if let SubScreen::Configure { server, detail, .. } = &mut self.subscreen
                            {
                                server.players.clone_from(&players);
                                if let Some(Ok(detail)) = detail {
                                    detail.players = players;
                                }
                            }
                        }
                        // `RealmsInviteScreen.onInvite`: any refusal reads as the fixed
                        // "no such player" text, not the service's own message.
                        Err(_) => {
                            *error = Some(crate::lang::get("mco.configure.world.players.error"))
                        }
                    }
                }
            }
            SubScreen::Backups {
                server,
                slot_id,
                backups,
                list_job,
                restore_job,
                download_task,
                ..
            } => {
                if let Some(result) = list_job.as_ref().and_then(take) {
                    *list_job = None;
                    // `fetchRealmsBackups`: a failure only logs; the list stays empty.
                    *backups = Some(result);
                }
                if let Some(task) = restore_job.as_ref()
                    && let Some(result) = take(&task.job)
                {
                    *restore_job = None;
                    match result {
                        // `RestoreTask`: the configuration screen again.
                        Ok(()) => back_to_worlds = Some(server.clone()),
                        Err(e) => restore_error = Some((server.clone(), e)),
                    }
                }
                if let Some(task) = download_task.as_ref()
                    && let Some(result) = take(&task.job)
                {
                    *download_task = None;
                    match result {
                        // `DownloadTask.run`: the download screen replaces the task screen.
                        Ok(download) => download_ready = Some((server.clone(), *slot_id, download)),
                        // A service error: `RealmsGenericErrorScreen(e, lastScreen)`.
                        Err(e) => download_error = Some((server.clone(), *slot_id, e)),
                    }
                }
            }
            SubScreen::DownloadLatest {
                server,
                slot_id,
                download,
                world_name,
                size_job,
                progress,
                job,
                error,
                done,
                started,
                ..
            } => {
                // `checkDownloadSize`: the HEAD runs once; an answer over the limit asks
                // (`warningAcknowledgePopupScreen`), any other starts `downloadSave`.
                if let Some(size) = size_job.as_ref().and_then(take) {
                    *size_job = None;
                    if size >= download::SIZE_LIMIT {
                        oversized_warning = Some((
                            server.clone(),
                            *slot_id,
                            download.clone(),
                            world_name.clone(),
                            *started,
                        ));
                    } else {
                        start_download =
                            Some((download.clone(), world_name.clone(), Arc::clone(progress)));
                    }
                }
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    *done = true;
                    if let Err(e) = result {
                        *error = Some(e);
                    }
                }
            }
            SubScreen::InviteCodes {
                server,
                codes,
                selected,
                list_job,
                job,
                ..
            } => {
                if let Some(result) = list_job.as_ref().and_then(take) {
                    *list_job = None;
                    match result {
                        Ok(list) => *codes = Some(Ok(list)),
                        // `handleFailure`: the failure replaced the screen with the generic
                        // error screen, whose next screen is the configuration screen.
                        Err(e) => codes_error = Some((server.clone(), e)),
                    }
                }
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        // A create or delete: the list reads again.
                        Ok(()) => refetch_codes = true,
                        // `handleFailure`: the generic error screen, returning to the
                        // codes list it was over.
                        Err(e) => {
                            codes_action_error =
                                Some((server.clone(), codes.clone(), *selected, e));
                        }
                    }
                }
            }
            SubScreen::ResetWorld {
                server,
                kind,
                templates,
                job,
                reset,
                ..
            } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    *templates = Some(result);
                }
                if let Some(result) = reset.as_ref().map(|task| &task.job).and_then(take) {
                    *reset = None;
                    match result {
                        // `resetWorldRunnable`: the configuration screen again, the list
                        // reloaded (`RealmsMainScreen.refreshServerList`); a new Realm goes
                        // back to the list it was created from.
                        Ok(()) => match kind {
                            ResetKind::NewRealm => {
                                created = true;
                            }
                            _ => {
                                refresh = true;
                                back_to_worlds = Some(server.clone());
                            }
                        },
                        Err(e) => task_error = Some(e.text()),
                    }
                }
            }
            SubScreen::TemplateList {
                server,
                templates,
                job,
                group,
                select,
                error,
                ..
            } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        // `fetchTemplatesAsync`: each page joins the list as it arrives;
                        // the next one is asked for while the answer is not the last page.
                        Ok((page, next_page, last)) => {
                            templates.extend(page);
                            if !last && let Some(client) = client() {
                                let world_type = group
                                    .map_or("MINIGAME", TemplateGroup::world_type)
                                    .to_owned();
                                *job = Some(spawn(move || {
                                    fetch_template_page(&client, &world_type, next_page, 10)
                                }));
                            }
                        }
                        // `fetchTemplatesAsync`: a page failure keeps the list and shows
                        // `mco.template.select.failure` when nothing arrived.
                        Err(e) => *error = Some(e.text()),
                    }
                }
                if let Some(result) = select.as_ref().map(|task| &task.job).and_then(take) {
                    *select = None;
                    match result {
                        // `SwitchMinigameTask`: the configuration screen again.
                        // `templateSelectionCallback` already called
                        // `stateChanged()` for the switch.
                        Ok(()) => {
                            back_to_worlds = Some(server.clone());
                            // Only on the minigame list (`group: None`); a
                            // reset-template completion is no `stateChanged`.
                            if group.is_none() {
                                state_changed = true;
                            }
                        }
                        Err(e) => task_error = Some(e.text()),
                    }
                }
            }
            SubScreen::AddRealm {
                trial, trial_job, ..
            } => {
                if let Some(result) = trial_job.as_ref().and_then(take) {
                    *trial_job = None;
                    // A failed ask leaves the note off, as `trialAvailable` staying false does.
                    *trial = result.unwrap_or(false);
                }
            }
            SubScreen::Uploading {
                job, error, done, ..
            } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    *done = true;
                    if let Err(e) = result {
                        *error = Some(e);
                    }
                }
            }
            SubScreen::CreateWorldUpload { request, job, .. } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    let request = request.clone();
                    *job = None;
                    match result {
                        // `RealmsCreateWorldFlow.createWorld`'s success: the return screen
                        // (the configuration screen) — or, for a Realm just created, it is
                        // played (`RealmsMainScreen.play(server, returnScreen, true)`).
                        Ok(()) => {
                            if request.creation.is_some() {
                                return self.start_join_after_create(request.server);
                            }
                            self.back_to_configure_worlds(request.server);
                        }
                        // `RealmsUploadCanceledException`: the reset screen it started from.
                        Err(upload::UploadError::Cancelled) => {
                            self.subscreen = Self::reset_screen(request);
                        }
                        // `RealmsGenericErrorScreen(mco.create.world.failed, lastScreen)`:
                        // the generic title over that message.
                        Err(_) => {
                            self.subscreen = SubScreen::Error {
                                title: crate::lang::get("mco.errorMessage.generic"),
                                detail: crate::lang::get("mco.create.world.failed"),
                                next: Box::new(Self::reset_screen(request)),
                            };
                        }
                    }
                }
            }
            SubScreen::EditCode {
                server,
                code,
                active,
                expiration,
                job,
                ..
            } => {
                if let Some(result) = job.as_ref().and_then(take) {
                    *job = None;
                    match result {
                        // The update or delete is saved: back to the list, which reads again.
                        Ok(()) => saved_code = true,
                        // `handleFailure`: the generic error screen, whose next is this
                        // edit screen again.
                        Err(e) => {
                            edit_error =
                                Some((server.clone(), code.clone(), *active, *expiration, e));
                        }
                    }
                }
            }
            SubScreen::Connecting { .. } => return self.poll_join(),
            SubScreen::Terms { .. } => return self.poll_terms(),
            _ => {}
        }
        if let Some(detail) = task_error {
            self.show_generic_error(detail);
        }
        if let Some((server, e)) = restore_error {
            let code = e.code();
            let detail = e.text();
            self.subscreen = SubScreen::Error {
                title: crate::lang::tr(
                    "mco.errorMessage.realmsService.realmsError",
                    &[&code as &dyn std::fmt::Display],
                ),
                detail,
                next: Box::new(configure_screen(server, ConfigureTab::Worlds)),
            };
        }
        if let Some((server, slot_id, e)) = download_error {
            // `DownloadTask.run`'s `RealmsServiceException`: the generic error screen's
            // next screen is the backup list it started from.
            let code = e.code();
            self.subscreen = SubScreen::Error {
                title: crate::lang::tr(
                    "mco.errorMessage.realmsService.realmsError",
                    &[&code as &dyn std::fmt::Display],
                ),
                detail: e.text(),
                next: Box::new(SubScreen::Backups {
                    server,
                    slot_id,
                    backups: None,
                    list_job: None,
                    restore_job: None,
                    download_task: None,
                    selected: None,
                    scroll: crate::ui::Scroll::default(),
                }),
            };
        }
        if let Some((server, slot_id, download, world_name, started)) = oversized_warning {
            // `warningAcknowledgePopupScreen(this, ...)` over the download screen.
            self.subscreen = SubScreen::Popup(Popup::DownloadOversized {
                server,
                slot_id,
                download,
                world_name,
                started,
            });
        }
        if let Some((download, world_name, progress)) = start_download {
            self.start_download(download, world_name, progress);
        }
        if let Some((server, slot_id, download)) = download_ready {
            // `DownloadTask.run`: `setScreen(new RealmsDownloadLatestWorldScreen(lastScreen,
            // worldDownload, downloadName, ...))`; its `init` checks the size.
            let world_name = Self::download_name(&server);
            let size_job = {
                let link = download.download_link.clone();
                spawn(move || download::content_length(&link))
            };
            self.subscreen = SubScreen::DownloadLatest {
                server,
                slot_id,
                download,
                world_name,
                size_job: Some(size_job),
                progress: Arc::new(download::DownloadProgress::default()),
                job: None,
                error: None,
                done: false,
                started: Instant::now(),
                speed: std::cell::Cell::new((0, Instant::now(), 0)),
            };
        }
        if let Some((server, e)) = codes_error {
            let code = e.code();
            let detail = e.text();
            self.subscreen = SubScreen::Error {
                title: crate::lang::tr(
                    "mco.errorMessage.realmsService.realmsError",
                    &[&code as &dyn std::fmt::Display],
                ),
                detail,
                next: self
                    .players_parent
                    .take()
                    .unwrap_or_else(|| Box::new(configure_screen(server, ConfigureTab::Players))),
            };
        }
        if let Some((server, code, active, expiration, e)) = edit_error {
            let error_code = e.code();
            let detail = e.text();
            self.subscreen = SubScreen::Error {
                title: crate::lang::tr(
                    "mco.errorMessage.realmsService.realmsError",
                    &[&error_code as &dyn std::fmt::Display],
                ),
                detail,
                next: Box::new(SubScreen::EditCode {
                    server,
                    code,
                    active,
                    expiration,
                    job: None,
                    error: None,
                }),
            };
        }
        if let Some((server, codes, selected, e)) = codes_action_error {
            let error_code = e.code();
            let detail = e.text();
            self.subscreen = SubScreen::Error {
                title: crate::lang::tr(
                    "mco.errorMessage.realmsService.realmsError",
                    &[&error_code as &dyn std::fmt::Display],
                ),
                detail,
                next: Box::new(SubScreen::InviteCodes {
                    server,
                    codes,
                    list_job: None,
                    job: None,
                    error: None,
                    selected,
                }),
            };
        }
        if settings_saved && let Some(action) = self.after_save.take() {
            let _ = self.run_after_save(action);
        }
        if refetch_codes {
            self.start_invite_codes();
        }
        if saved_code {
            self.back_to_codes();
        }
        if open_region_screen {
            self.open_region_preference();
        }
        if created {
            // `RealmsCreateRealmScreen.showResetWorldScreen`'s callback: the list again, read
            // from the service (`RealmsMainScreen.refreshServerList`).
            self.subscreen = SubScreen::Main;
            self.selected = None;
            self.refresh();
        }
        if let Some(e) = fetch_error {
            // `RealmsConfigureWorldScreen.createErrorScreen`: the fetch failure replaces
            // the screen; the list it was opened from returns.
            let code = e.code();
            self.subscreen = SubScreen::Error {
                title: crate::lang::tr(
                    "mco.errorMessage.realmsService.realmsError",
                    &[&code as &dyn std::fmt::Display],
                ),
                detail: e.text(),
                next: Box::new(SubScreen::Main),
            };
        }
        if let Some(server) = back_to_worlds {
            self.back_to_configure_worlds(server);
        }
        if slot_options_saved {
            self.back_to_worlds();
        }
        if refetch_detail {
            self.start_configure_detail();
        }
        self.configure_changed |= state_changed;
        if refresh {
            self.refresh();
        }
        Outcome::None
    }

    /// `GetServerDetailsTask.run` once the address came back.
    fn poll_join(&mut self) -> Outcome {
        let Some((job, _)) = &self.joining else {
            return Outcome::None;
        };
        let Some(result) = take(job) else {
            return Outcome::None;
        };
        self.joining = None;
        let SubScreen::Connecting { server, last, .. } = self.subscreen.clone() else {
            return Outcome::None;
        };
        let address = match result {
            Ok(address) => address,
            Err(e) => {
                // 6002: a new account has not agreed to the Realms terms yet; vanilla
                // shows `RealmsTermsScreen` over the screen that started the join.
                if e.code() == 6002 {
                    self.subscreen = SubScreen::Terms {
                        server,
                        last,
                        agree: None,
                    };
                    return Outcome::None;
                }
                // 6006: the world is out of date; only its owner can reset it.
                let owner = session().is_some_and(|s| server.owned_by(s.uuid));
                let detail = if e.code() == 6006 && !owner {
                    format!(
                        "{} {}",
                        crate::lang::get("mco.brokenworld.nonowner.title"),
                        crate::lang::get("mco.brokenworld.nonowner.error")
                    )
                } else {
                    e.text()
                };
                // `LongRunningTask.error`: `RealmsGenericErrorScreen` replaces the screen.
                self.show_generic_error(detail);
                return Outcome::None;
            }
        };
        let Some(target) = address.address.as_deref().and_then(connect_address) else {
            log::warn!("Horizon: Realms gave no usable address to join");
            // `GetServerDetailsTask`: the failure replaces the connecting screen.
            self.show_generic_error(crate::lang::get("mco.errorMessage.connectionFailure"));
            return Outcome::None;
        };
        match (address.resource_pack_url, address.resource_pack_hash) {
            // `new URL(..)` fails in scheduleResourcePackDownload: the pack can't download.
            (Some(url), Some(_)) if !crate::server_packs::valid_url(&url) => {
                self.show_generic_error(crate::lang::get("mco.download.resourcePack.fail"));
                Outcome::None
            }
            (Some(url), Some(hash)) => {
                let pack = RealmsPack {
                    address: target,
                    id: pack_id(&server),
                    url,
                    hash,
                };
                self.subscreen = SubScreen::Popup(Popup::ResourcePack { pack });
                Outcome::None
            }
            _ => {
                self.subscreen = SubScreen::Main;
                Outcome::Connect(target)
            }
        }
    }

    /// `RealmsTermsScreen.agreedToTos`: the service's answer, then the join again.
    fn poll_terms(&mut self) -> Outcome {
        let result = {
            let SubScreen::Terms { agree, .. } = &self.subscreen else {
                return Outcome::None;
            };
            let Some(job) = agree else {
                return Outcome::None;
            };
            take(job)
        };
        let Some(result) = result else {
            return Outcome::None;
        };
        let SubScreen::Terms { server, last, .. } = self.subscreen.clone() else {
            return Outcome::None;
        };
        match result {
            // `RealmsTermsScreen.agreedToTos`: a new `GetServerDetailsTask` with the same
            // `lastScreen`.
            Ok(()) => self.start_join_from(server, last),
            // Vanilla logs the failure and stays on the terms screen.
            Err(e) => {
                log::warn!("Horizon: couldn't agree to the Realms terms: {}", e.text());
                self.subscreen = SubScreen::Terms {
                    server,
                    last,
                    agree: None,
                };
                Outcome::None
            }
        }
    }
}
