use super::*;

impl Screen {
    /// `RealmsConfigureWorldScreen` with the worlds tab, its data read again: the screen a
    /// finished reset (or upload) leaves (`resetWorldRunnable`, `getNewScreen`).
    pub(super) fn back_to_configure_worlds(&mut self, server: RealmServer) {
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

    /// `RealmsWorldsTab.resetButtonPressed`: a minigame Realm picks another template, any other
    /// Realm replaces the active slot's world.
    pub(super) fn reset_button(&mut self) {
        let SubScreen::Configure {
            server,
            tab: ConfigureTab::Worlds,
            detail: Some(Ok(detail)),
            ..
        } = &self.subscreen
        else {
            return;
        };
        let server = server.clone();
        let slot = server.active_slot;
        if server.world_type == "MINIGAME" {
            self.open_template_list(server, slot, ResetKind::Reset, None, None);
            return;
        }
        let empty = detail
            .slots
            .get(&detail.active_slot)
            .is_none_or(|slot| slot.options.empty);
        let kind = if empty {
            ResetKind::Empty
        } else {
            ResetKind::Reset
        };
        self.open_reset_world(server, slot, kind, None);
    }

    /// `new RealmsResetWorldScreen`: `init` asks the service for page 1 of each group.
    pub(super) fn open_reset_world(
        &mut self,
        server: RealmServer,
        slot: i32,
        kind: ResetKind,
        creation: Option<(String, String)>,
    ) {
        let job = client().map(|client| {
            spawn(move || {
                [
                    client.fetch_world_templates(1, 10, "NORMAL"),
                    client.fetch_world_templates(1, 10, "ADVENTUREMAP"),
                    client.fetch_world_templates(1, 10, "EXPERIENCE"),
                    client.fetch_world_templates(1, 10, "INSPIRATION"),
                ]
            })
        });
        self.subscreen = SubScreen::ResetWorld {
            server,
            slot,
            kind,
            creation,
            templates: None,
            job,
            reset: None,
            error: None,
        };
    }

    /// `new RealmsSelectWorldTemplateScreen`: its first page (the reset screen's when it has
    /// one) and the rest of the pages, then the list.
    pub(super) fn open_template_list(
        &mut self,
        server: RealmServer,
        slot: i32,
        kind: ResetKind,
        creation: Option<(String, String)>,
        group: Option<TemplateGroup>,
    ) {
        let prefetched = match (&self.subscreen, group) {
            (
                SubScreen::ResetWorld {
                    templates: Some(lists),
                    ..
                },
                Some(wanted),
            ) => lists[wanted.index()].clone().ok(),
            _ => None,
        };
        let (templates, next_page, page_size) = match prefetched {
            Some(page) => (page.templates, page.page + 1, page.size.max(10)),
            // `new WorldTemplatePaginatedList(10)`: page 0 of ten, so page 1 is next.
            None => (Vec::new(), 1, 10),
        };
        let job = client().map(|client| {
            let world_type = group
                .map_or("MINIGAME", TemplateGroup::world_type)
                .to_owned();
            spawn(move || fetch_template_page(&client, world_type.as_str(), next_page, page_size))
        });
        self.subscreen = SubScreen::TemplateList {
            server,
            slot,
            kind,
            creation,
            group,
            templates,
            selected: None,
            scroll: crate::ui::Scroll::default(),
            job,
            select: None,
            icons: std::cell::RefCell::new(Vec::new()),
            error: None,
        };
    }

    /// `RealmsSelectWorldTemplateScreen.selectTemplate`: the minigame task, or the reset.
    /// `RealmsSelectFileToUploadScreen.upload`: the selected row of the filtered list
    /// opens the upload screen (the button and a row's Enter both run it).
    pub(super) fn upload_selected(&mut self) {
        let SubScreen::UploadSelect {
            server,
            slot,
            creation,
            worlds,
            selected,
            query,
            ..
        } = &self.subscreen
        else {
            return;
        };
        let Some(world) = selected
            .and_then(|i| {
                worlds
                    .iter()
                    .filter(|world| upload_matches(world, query))
                    .nth(i)
            })
            .cloned()
        else {
            return;
        };
        let (server, slot) = (server.clone(), *slot);
        let creation = creation.clone();
        self.start_upload(server, slot, world, creation);
    }

    pub(super) fn select_template(&mut self) {
        let t = crate::lang::get;
        let SubScreen::TemplateList {
            server,
            slot,
            kind,
            creation,
            group,
            templates,
            selected,
            ..
        } = &self.subscreen
        else {
            return;
        };
        let Some(template) = selected.and_then(|i| templates.get(i)).cloned() else {
            return;
        };
        let (server, slot, kind, group) = (server.clone(), *slot, *kind, *group);
        let creation = creation.clone();
        if group.is_none() {
            // `RealmsWorldsTab.templateSelectionCallback`: `stateChanged()` for a
            // MINIGAME template, before `SwitchMinigameTask` starts.
            self.configure_changed = true;
            // `SwitchMinigameTask`: `putIntoMinigameMode`, then the configuration screen; the
            // task asks again when the service says no (`for i = 0; i < 25`).
            let task = client().map(|client| {
                let (realm_id, minigame) = (server.id, template.id.clone());
                let title = Arc::new(Mutex::new(t("mco.minigame.world.starting.screen.title")));
                let abort = Arc::new(AtomicBool::new(false));
                let job = {
                    let abort = Arc::clone(&abort);
                    spawn(move || {
                        for _ in 0..25 {
                            if abort.load(Ordering::Relaxed) {
                                return Ok(());
                            }
                            if client.put_into_minigame_mode(realm_id, &minigame)? {
                                break;
                            }
                        }
                        Ok(())
                    })
                };
                RunningTask { job, title, abort }
            });
            if let SubScreen::TemplateList { select, .. } = &mut self.subscreen {
                *select = task;
            }
            return;
        }
        // `ResettingTemplateWorldTask`: the reset screen again, `runResetTasks`' task list
        // running in a `RealmsLongRunningMcoTaskScreen` whose title follows each task.
        let first = creation
            .as_ref()
            .map_or_else(|| t(kind.task_title()), |_| t("mco.create.world.wait"));
        let task = client().map(|client| {
            let (realm_id, active, template_id) = (server.id, server.active_slot, template.id);
            let title = Arc::new(Mutex::new(first));
            let abort = Arc::new(AtomicBool::new(false));
            let job = {
                let (title, abort) = (Arc::clone(&title), Arc::clone(&abort));
                let creation = creation.clone();
                spawn(move || {
                    // `runResetTasks`: `RealmCreationTask` runs before the slot switch and
                    // the reset, then `SwitchSlotTask` when the slot is not the active one.
                    if let Some((name, description)) = creation.as_ref() {
                        client.initialize_realm(realm_id, name, description)?;
                    }
                    if abort.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    if slot != active {
                        *title.lock().expect("a task title") =
                            t("mco.minigame.world.slot.screen.title");
                        client.switch_slot(realm_id, slot)?;
                        if abort.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                    }
                    *title.lock().expect("a task title") = t(kind.task_title());
                    let template_id = template_id.parse::<i64>().map_err(|_| RealmsError::Parse)?;
                    client
                        .reset_world_with_template(realm_id, template_id)
                        .map(drop)
                })
            };
            RunningTask { job, title, abort }
        });
        self.subscreen = SubScreen::ResetWorld {
            server,
            slot,
            kind,
            creation: creation.clone(),
            templates: None,
            job: None,
            reset: task,
            error: None,
        };
    }

    /// `RealmsUploadScreen`: the local world's folder on a worker, packed and posted.
    pub(super) fn start_upload(
        &mut self,
        server: RealmServer,
        slot: i32,
        world: crate::title::WorldEntry,
        creation: Option<(String, String)>,
    ) {
        let Some(saves) = self.saves.clone() else {
            return;
        };
        let progress = Arc::new(upload::UploadProgress::default());
        let job = client().map(|client| {
            let progress = Arc::clone(&progress);
            let active = server.active_slot;
            let options =
                RealmWorldOptions {
                    // `RealmsWorldOptions.createFromSettings`: the world's own settings, its saved
                    // version as the world version.
                    spawn_protection: 0,
                    force_game_mode: false,
                    difficulty: crate::save::Level::read_summary(&saves.join(&world.folder))
                        .map_or(2, |level| {
                            crate::title::DIFFICULTIES
                                .iter()
                                .position(|d| *d == level.difficulty)
                                .unwrap_or(2) as i32
                        }),
                    game_mode: world.game_mode,
                    slot_name: world.name.clone(),
                    version: world.version.clone(),
                    compatibility: "UNVERIFIABLE".into(),
                    template_id: -1,
                    template_image: None,
                    empty: false,
                };
            let realm_slot = RealmSlot {
                slot_id: slot,
                options,
                settings: vec![RealmSetting {
                    name: "hardcore".into(),
                    value: world.hardcore.to_string(),
                }],
            };
            let world_dir = saves.join(&world.folder);
            spawn(move || {
                let archive = upload::pack_world(&world_dir, &progress)?;
                if progress.is_cancelled() {
                    return Err(upload::UploadError::Cancelled);
                }
                // `RealmsUploadScreen.init`'s tasks: `RealmCreationTask` (initializeRealm) runs
                // first, then the slot switch, then the upload itself.
                if let Some((name, description)) = creation.as_ref() {
                    client
                        .initialize_realm(server.id, name, description)
                        .map_err(|e| upload::UploadError::Failed(e.text()))?;
                }
                if progress.is_cancelled() {
                    return Err(upload::UploadError::Cancelled);
                }
                // `RealmsUploadScreen.init`: `SwitchSlotTask` first, when the slot isn't active.
                if slot != active {
                    client
                        .switch_slot(server.id, slot)
                        .map_err(|e| upload::UploadError::Failed(e.text()))?;
                }
                upload::upload_archive(&client, server.id, &realm_slot, archive, &progress)
            })
        });
        self.subscreen = SubScreen::Uploading {
            server,
            slot,
            world,
            progress,
            job,
            error: None,
            done: false,
            started: Instant::now(),
        };
    }

    /// `RealmsCreateWorldFlow.createWorld`: the Create New World screen's settings become
    /// a temporary world (`createTemporaryWorldFolder`) that is packed and uploaded into
    /// the slot; `AlertScreen` (`mco.create.world.reset.title`) shows while it runs.
    pub fn start_create_world_upload(&mut self, request: CreateWorldRequest, world: CreatedWorld) {
        let progress = Arc::new(upload::UploadProgress::default());
        let job = client().map(|client| {
            let progress = Arc::clone(&progress);
            let server = request.server.clone();
            let slot = request.slot;
            let creation = request.creation.clone();
            spawn(move || {
                upload_created_world(&client, &server, slot, creation.as_ref(), &world, &progress)
            })
        });
        if job.is_none() {
            // The upload cannot run without the account's session: the same failure the
            // service's refusal would show, back to the reset screen.
            self.subscreen = SubScreen::Error {
                title: crate::lang::get("mco.errorMessage.generic"),
                detail: crate::lang::get("mco.create.world.failed"),
                next: Box::new(Self::reset_screen(request)),
            };
            return;
        }
        self.subscreen = SubScreen::CreateWorldUpload {
            request,
            progress,
            job,
        };
    }

    /// The Create New World screen's Back for the Generate New World tile
    /// (`CreateWorldScreen.openFresh`'s cancel): the screen the reset screen was opened
    /// from — the configuration screen, or the list for a Realm being created.
    pub fn cancel_create_world(&mut self, request: CreateWorldRequest) {
        match request.kind {
            ResetKind::NewRealm => {
                self.subscreen = SubScreen::Main;
                self.selected = None;
                self.refresh();
            }
            ResetKind::Reset | ResetKind::Empty => self.back_to_configure_worlds(request.server),
        }
    }

    /// `RealmsResetWorldScreen` again, as the reset's own tasks return to it.
    pub(super) fn reset_screen(request: CreateWorldRequest) -> SubScreen {
        SubScreen::ResetWorld {
            server: request.server,
            slot: request.slot,
            kind: request.kind,
            creation: request.creation,
            templates: None,
            job: None,
            reset: None,
            error: None,
        }
    }

    /// `RealmsMainScreen.play(server, returnScreen, true)` for a Realm that was just
    /// initialized: the address request without the list's Play gate (the list has not
    /// reloaded the Realm yet).
    pub(super) fn start_join_after_create(&mut self, server: RealmServer) -> Outcome {
        let last = Box::new(self.subscreen.clone());
        self.start_join_from(server, last)
    }

    /// `new RealmsSelectFileToUploadScreen`: the game's own worlds (`WorldSelectionList`), as the
    /// title screen lists them.
    pub(super) fn open_upload_select(
        &mut self,
        server: RealmServer,
        slot: i32,
        kind: ResetKind,
        creation: Option<(String, String)>,
    ) {
        let mut worlds = self
            .saves
            .as_deref()
            .map(crate::title::list_worlds)
            .unwrap_or_default();
        // LevelSummary.canUpload excludes worlds that require manual conversion.
        worlds.retain(|world| !world.manual_conversion);
        self.subscreen = SubScreen::UploadSelect {
            server,
            slot,
            kind,
            creation,
            worlds,
            selected: None,
            scroll: crate::ui::Scroll::default(),
            query: String::new(),
        };
    }
}
