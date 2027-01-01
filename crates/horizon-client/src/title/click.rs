use super::*;

impl Title {
    /// `TabManager.setCurrentTab`: the screen shows `tab`, whose own fields
    /// take no focus, and whether the open tab changed (the click sound).
    pub(super) fn select_create_tab(&mut self, tab: usize) -> bool {
        let Mode::Create { focus, options, .. } = &mut self.mode else {
            return false;
        };
        let changed = options.tab != tab;
        if changed {
            options.tab = tab;
            *focus = 2;
        }
        changed
    }
    /// `TabNavigationBar.keyPressed`: with Ctrl held, a digit picks a tab and
    /// Tab steps to the next one, or to the previous with Shift. `None` for a
    /// key the bar leaves alone, so a digit still reaches the field; otherwise
    /// whether to play the click sound, as a tab that changed does.
    pub fn tab_bar_key(
        &mut self,
        key: winit::keyboard::KeyCode,
        ctrl: bool,
        shift: bool,
    ) -> Option<bool> {
        // The rules and the experiments take the keys, and so does the read
        // that prepares the world.
        if !ctrl
            || self.preparing
            || self.rules.get_mut().is_some()
            || self.experiments.get_mut().is_some()
            || self.confirm_experiments.get_mut().is_some()
        {
            return None;
        }
        // The Realms configuration screen's `TabNavigationBar` takes the same keys.
        if let Mode::Realms(screen) = &mut self.mode {
            let was_players = screen.players_tab_ready();
            let changed = screen.tab_key(key, ctrl, shift);
            if changed == Some(true) && (was_players || screen.players_tab_ready()) {
                screen.clear_players_focus();
                self.focused_button = None;
            }
            return changed;
        }
        let Mode::Create { options, .. } = &self.mode else {
            return None;
        };
        let next = create_world::next_tab_index(options.tab, key, shift)?;
        Some(self.select_create_tab(next.min(create_world::tab_count() - 1)))
    }
    /// `AbstractSelectionList.mouseClicked`: the row under the pointer takes
    /// a click of any button (`ObjectSelectionList.Entry.mouseClicked` accepts
    /// them all), so a middle click selects a world and its Play, Edit and
    /// Delete buttons hear of it (`WorldSelectionList.setSelected`), without
    /// opening it. Only the left button joins, through [`Self::click`].
    pub fn select_world_at(&mut self, x: f32, y: f32, size: (f32, f32)) -> bool {
        let index = {
            let Mode::Select { worlds, .. } = &self.mode else {
                return false;
            };
            let Some((row, _)) = self.world_row_at(worlds, (x, y), size) else {
                return false;
            };
            let Some((index, _)) = self.visible_worlds(worlds).nth(row) else {
                return false;
            };
            index
        };
        if let Mode::Select { selected, .. } = &mut self.mode {
            *selected = Some(index);
        }
        true
    }

    /// The action and whether to play `AbstractWidget.playButtonClickSound`.
    /// Navigation buttons can return `Action::None` while still sounding.
    pub fn click(&mut self, x: f32, y: f32, size: (f32, f32)) -> (Action, bool) {
        self.remember_direct_address();
        // The game rules take the press in `press_rules`, which has the atlas.
        if self.rules.get_mut().is_some()
            || self.experiments.get_mut().is_some()
            || self.confirm_experiments.get_mut().is_some()
            || self.preparing
        {
            return (Action::None, false);
        }
        let (w, h) = (size.0.ceil(), size.1.ceil());
        // MenuTabBar: a new tab clears the focus and clicks.
        if let Some(tab) = create_world::tab_at(w, (x, y))
            && matches!(self.mode, Mode::Create { .. })
        {
            return (Action::None, self.select_create_tab(tab));
        }
        // The SafetyScreen's box toggles where it was last drawn.
        if let Mode::MultiplayerWarning { check } = &mut self.mode {
            let [bx, by, bw, bh] = self.warning_check.get();
            if (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y) {
                *check = !*check;
                return (Action::None, true);
            }
        }
        if let Mode::OptimizeConfirm { erase_cache, .. } = &mut self.mode {
            let [bx, by, bw, bh] = self.erase_check.get();
            if (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y) {
                *erase_cache = !*erase_cache;
                return (Action::None, true);
            }
        }
        if matches!(self.mode, Mode::Main) && !self.is_child_removed(Self::NOTICE_CHILD_ID) {
            let [bx, by, bw, bh] = self.credits_button.get();
            if (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y) {
                return (Action::Credits, true);
            }
        }
        let hit = self
            .buttons(w, h)
            .into_iter()
            .find(|b| b.enabled && x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + 20.0)
            .map(|b| b.id);
        // Buttons retain focus; clicking a multiplayer text field drops it.
        if hit.is_some() || matches!(&self.mode, Mode::Multiplayer(screen) if screen.has_fields()) {
            self.focused_button = hit;
        }
        if matches!(self.mode, Mode::CreateBuffet { .. }) {
            self.buffet_click(x, y, (w, h), hit);
            self.drop_button_focus_for_field(hit);
            return (Action::None, hit.is_some());
        }
        if matches!(self.mode, Mode::CreateFlat { .. }) {
            self.flat_click(x, y, (w, h), hit);
            self.drop_button_focus_for_field(hit);
            return (Action::None, hit.is_some());
        }
        let sound = hit.is_some()
            || matches!(&self.mode, Mode::Realms(screen) if screen.reset_tile_at(x, y, (w, h)).is_some()
                || screen.player_control_at((x, y), (w, h)).is_some());
        let action = self.click_action(x, y, (w, h), hit);
        self.drop_button_focus_for_field(hit);
        // World list selection is silent; launching its selected entry sounds.
        let sound = sound || matches!(action, Action::Play { .. });
        (action, sound)
    }
    /// A click that misses every button and leaves an edit box focused moves the focus
    /// to that box (`Screen.setFocused`): a focused button must not keep reacting to
    /// Space, which the box now types.
    pub(super) fn drop_button_focus_for_field(&mut self, hit: Option<u8>) {
        if hit.is_none() && self.has_caret_field() {
            self.focused_button = None;
        }
    }
    pub(super) fn click_action(
        &mut self,
        x: f32,
        y: f32,
        (w, h): (f32, f32),
        hit: Option<u8>,
    ) -> Action {
        if matches!(self.mode, Mode::CreatePreset { .. }) {
            if let Some(94 | 95) = hit {
                self.close_preset_editor(hit == Some(94));
            }
            return Action::None;
        }
        if hit == Some(26)
            && self.preset_data.is_some()
            && let Mode::Create { options, .. } = &self.mode
            && let Some(editor) = preset_editors::editor(options.preset_id())
            && let Some(dimensions) = options.editor_dimensions()
        {
            self.set_mode(Mode::CreatePreset {
                parent: Box::new(self.mode.clone()),
                editor,
                dimensions: RefCell::new(dimensions),
            });
            return Action::None;
        }
        match (&mut self.mode, hit) {
            (Mode::Main, Some(1)) => {
                // The title button is no longer part of the world-select screen.
                // Clear it so Enter can activate the selected world after a
                // mouse click opened Select World.
                self.focused_button = None;
                self.enter_singleplayer();
                Action::None
            }
            (Mode::Main, Some(2)) => Action::Quit,
            (Mode::BanNotice(_), Some(id @ 120..=122)) => {
                // BanNoticeScreens' callback: Open in Browser opens the link, Copy copies it
                // and answers no; all of them run `next`.
                self.next_ban_notice();
                match id {
                    120 => Action::OpenUri(crate::ban_notice::SUSPENSION_HELP.to_owned()),
                    121 => Action::CopyText(crate::ban_notice::SUSPENSION_HELP.to_owned()),
                    _ => Action::None,
                }
            }
            (Mode::Main, Some(4)) => {
                self.open_server_list();
                Action::None
            }
            (Mode::MultiplayerWarning { check }, Some(70)) => {
                // SafetyScreen Proceed: the box saves the choice.
                if *check {
                    self.skip_multiplayer_warning = true;
                }
                self.set_mode(Mode::Multiplayer(crate::multiplayer::Screen::list(
                    &self.saves,
                )));
                Action::None
            }
            (Mode::Main, Some(8)) => {
                // The upload screen lists the game's own worlds (`saves`).
                self.set_mode(Mode::Realms(crate::realms::Screen::from_title(Some(
                    self.saves.clone(),
                ))));
                Action::None
            }
            (Mode::Realms(screen), hit) => {
                let was_players = screen.players_tab_ready();
                let outcome = screen.click(hit, x, y, (w, h));
                // `AbstractSelectionList.mouseClicked`: a row takes keyboard focus.
                // On a subpage transition the old screen's ordinary button cannot mask
                // the UUID that will regain focus when Players is restored.
                if screen.take_list_click() || was_players != screen.players_tab_ready() {
                    self.focused_button = None;
                }
                self.realms_outcome(outcome)
            }
            (Mode::MultiplayerWarning { .. }, Some(71)) => {
                self.set_mode(Mode::Main);
                Action::None
            }
            (Mode::Multiplayer(_), hit) => match self.multiplayer_click(hit, x, y, (w, h)) {
                crate::multiplayer::Outcome::Back => {
                    self.set_mode(Mode::Main);
                    Action::None
                }
                crate::multiplayer::Outcome::Connect {
                    address,
                    lan,
                    server_name,
                } => Action::Connect {
                    address,
                    lan,
                    realm: false,
                    server_name,
                },
                // ConfirmLinkScreen's callback: the parent screen returns, then the link opens
                // or is copied.
                crate::multiplayer::Outcome::OpenUri(url, back) => {
                    self.set_mode(Mode::Multiplayer(*back));
                    Action::OpenUri(url)
                }
                crate::multiplayer::Outcome::CopyText(url, back) => {
                    self.set_mode(Mode::Multiplayer(*back));
                    Action::CopyText(url)
                }
                crate::multiplayer::Outcome::OpenFolder(dir) => {
                    if let Err(e) = crate::desktop::open_path(&dir) {
                        log::warn!("Horizon: could not open {}: {e}", dir.display());
                    }
                    Action::None
                }
                crate::multiplayer::Outcome::Realms => {
                    self.open_realms_after_disconnect();
                    Action::None
                }
                crate::multiplayer::Outcome::Worlds => {
                    self.enter_singleplayer();
                    Action::None
                }
                crate::multiplayer::Outcome::None | crate::multiplayer::Outcome::Open(_) => {
                    Action::None
                }
            },
            (Mode::Main, Some(5)) => {
                self.set_mode(
                    crate::multiplayer::title_entry().map_or(Mode::Main, Mode::Multiplayer),
                );
                Action::None
            }
            (Mode::Onboarding(_), Some(onboarding::NARRATOR)) => Action::Narrator,
            (Mode::Onboarding(_), Some(onboarding::SOUNDS)) => Action::Sounds,
            (Mode::Onboarding(_), Some(onboarding::ACCESSIBILITY)) => Action::Accessibility,
            (Mode::Onboarding(_), Some(onboarding::LANGUAGE)) => Action::Language,
            (Mode::Onboarding(_), Some(onboarding::CONTINUE)) => {
                self.onboarding_close();
                Action::None
            }
            (Mode::Main, Some(3)) => Action::Options,
            (Mode::Main, Some(7)) => Action::Accessibility,
            (Mode::Main, Some(6)) => Action::Language,
            (Mode::Main, Some(id)) if id >= ADDED_BUTTON_BASE => {
                let state = horizon_hooks::title::Title::new(self.mods);
                self.registered_title_buttons()
                    .get(usize::from(id - ADDED_BUTTON_BASE))
                    .filter(|button| button.shown(&state))
                    .map_or(Action::None, |button| match button.opens() {
                        horizon_hooks::title::Opens::Mods => Action::Mods,
                        _ => Action::None,
                    })
            }
            (Mode::Select { worlds, selected }, Some(10)) => {
                match selected.and_then(|i| worlds.get(i)).cloned() {
                    Some(world) => self.play(world),
                    None => Action::None,
                }
            }
            (Mode::BackupBeforeUpgrade { world, stem, .. }, Some(40)) => {
                let world = world.clone();
                self.backup_then_open = Some(stem.is_some());
                self.start_backup(world);
                Action::None
            }
            (Mode::BackupBeforeUpgrade { world, stem, .. }, Some(41)) => {
                let (world, stem_asked) = (world.clone(), stem.is_some());
                self.after_prompt(world, stem_asked)
            }
            (Mode::GraphicsApi(_), Some(id)) => {
                self.click_graphics_api(id);
                Action::None
            }
            // A native mod's request (`request_world`): Yes runs Play's checks, No goes back.
            (Mode::WorldRequest { .. }, Some(104)) => self.answer_world_request(),
            (Mode::WorldRequest { .. }, Some(105)) => {
                self.escape();
                Action::None
            }
            // ConfirmScreen: Continue loads the world, Back (or Escape) leaves it closed.
            (Mode::LowDiskSpace { world }, Some(94)) => Action::Play {
                folder: world.folder.clone(),
            },
            (Mode::LowDiskSpace { .. }, Some(95))
            | (Mode::MissingBiomeRegions { .. }, Some(97)) => {
                self.escape();
                Action::None
            }
            (Mode::DatapackFailure { folder, .. }, Some(id @ (106 | 107))) => {
                let folder = folder.clone();
                self.answer_datapack_failure(folder, id == 106)
            }
            (Mode::MissingBiomeRegions { world, .. }, Some(96)) => {
                let world = world.clone();
                self.open_with_vanilla_regions(world)
            }
            (Mode::MissingMods { world, .. }, Some(id @ 101..=103)) => {
                let world = world.clone();
                self.answer_missing_mods(world, id)
            }
            (Mode::Edit { world, name, .. }, Some(98)) => {
                let (world, name) = (world.clone(), name.clone());
                self.set_mode(Mode::AdoptBiomeRegions { world, name });
                Action::None
            }
            (Mode::AdoptBiomeRegions { world, name }, Some(id @ (99 | 100))) => {
                let (world, name) = (world.clone(), name.clone());
                self.answer_adopt_regions(world, name, id == 99)
            }
            (
                Mode::OptimizeConfirm {
                    world, erase_cache, ..
                },
                Some(43),
            ) => {
                let (world, erase_cache) = (world.clone(), *erase_cache);
                // Optimize refuses a native world: no backup for an operation that won't run.
                let Some(lock) = self.lock_for_optimize(&world) else {
                    return Action::None;
                };
                self.optimize_after_backup = Some((erase_cache, lock));
                self.start_backup(world);
                Action::None
            }
            (
                Mode::OptimizeConfirm {
                    world, erase_cache, ..
                },
                Some(44),
            ) => {
                let (world, erase_cache) = (world.clone(), *erase_cache);
                self.begin_optimize(world, erase_cache);
                Action::None
            }
            (Mode::OptimizeConfirm { .. }, Some(45)) => {
                self.escape();
                Action::None
            }
            (Mode::Optimize { .. }, Some(46)) => {
                self.end_optimize();
                Action::None
            }
            (Mode::BackupBeforeUpgrade { world, .. }, Some(42)) => {
                let folder = world.folder.clone();
                self.back_from_world(&folder);
                Action::None
            }
            (Mode::Select { .. }, Some(11)) => {
                self.create_return_to_main = false;
                self.create_recreated = false;
                // `CreateWorldScreen.openCreateWorldScreen`: the world
                // generation data is read first, behind a loading screen;
                // the game opens the create screen after (`preparing`).
                self.preparing = true;
                Action::None
            }
            (Mode::Select { worlds, selected }, Some(id @ 13..=15)) => {
                let Some(world) = selected.and_then(|i| worlds.get(i)).cloned() else {
                    return Action::None;
                };
                match id {
                    // WorldListEntry.editWorld: a world that can't be accessed isn't edited.
                    13 => {
                        let access =
                            match super::world_management::symlinks(&self.saves, &world.folder) {
                                Ok(links) if links.is_empty() => crate::save::SessionLock::acquire(
                                    &self.saves.join(&world.folder),
                                )
                                .map_err(|e| e.to_string()),
                                Ok(_) => {
                                    self.warn_of_symlinks(self.mode.clone());
                                    return Action::None;
                                }
                                Err(error) => Err(error.to_string()),
                            };
                        match access {
                            Ok(_) => self.edit_world(world.name.clone(), world),
                            Err(error) => {
                                log::error!("Failed to access level {}: {error}", world.folder);
                                self.return_to_list(Some(&world.folder));
                                self.pending_toast = Some(WorldToast::AccessFailure(world.folder));
                            }
                        }
                    }
                    14 => self.set_mode(Mode::Delete { world }),
                    _ => {
                        let level = Level::read(&self.saves.join(&world.folder));
                        // WorldListEntry.recreateWorld: a world that will not read is an
                        // AlertScreen over the list.
                        let Some(level) = level else {
                            self.set_mode(Mode::Error {
                                message: lang::get_or(
                                    "selectWorld.recreate.error.text",
                                    "Something went wrong while trying to recreate a world.",
                                ),
                                return_to: Box::new(self.mode.clone()),
                                alert: Some(Alert::Recreate),
                            });
                            return Action::None;
                        };
                        self.create_return_to_main = false;
                        // `CreateWorldScreen.createFromExisting`.
                        self.create_recreated = true;
                        let mut options = WorldOptions::of_world(
                            &level,
                            world.commands,
                            &self.saves.join(&world.folder),
                            self.rule_registry.clone(),
                        );
                        options.set_additional_data_packs(self.additional_data_packs.clone());
                        options.restore_feature_packs(&self.resources, &level);
                        self.set_mode(Mode::Create {
                            name: level.name,
                            seed: level.seed.to_string(),
                            creative: level.creative,
                            focus: 0,
                            options,
                        });
                    }
                }
                Action::None
            }
            (Mode::Select { .. }, Some(12)) => {
                self.set_mode(Mode::Main);
                Action::None
            }
            (Mode::MissingMods { .. } | Mode::WorldRequest { .. }, None) => {
                self.press_missing_mods((x, y), (w, h))
            }
            (Mode::Select { .. }, None) => {
                self.search_focused =
                    (21.0..41.0).contains(&y) && (x - (w / 2.0).floor()).abs() < 100.0;
                let Mode::Select { worlds, .. } = &self.mode else {
                    unreachable!()
                };
                let (top, bottom, left, content) = self.world_list(worlds, (w, h));
                if self
                    .scroll
                    .get_mut()
                    .press((x, y), left + ROW_WIDTH + 8.0, top, bottom, content)
                {
                    return Action::None;
                }
                let Mode::Select { worlds, selected } = &self.mode else {
                    unreachable!()
                };
                let chosen = self
                    .world_row_at(worlds, (x, y), (w, h))
                    .and_then(|(row, rel)| {
                        let (index, world) = self.visible_worlds(worlds).nth(row)?;
                        Some((index, world.clone(), rel))
                    });
                if let Some((index, world, (rx, ry))) = chosen {
                    // WorldListEntry.mouseClicked: the icon joins at once.
                    let on_icon = (0.0..32.0).contains(&rx) && (0.0..32.0).contains(&ry);
                    // WorldListEntry.canInteract: only a world that can be played joins.
                    if (on_icon || *selected == Some(index)) && world.can_play() {
                        return self.play(world);
                    }
                    if let Mode::Select { selected, .. } = &mut self.mode {
                        *selected = Some(index);
                    }
                }
                Action::None
            }
            (Mode::Edit { world, name, .. }, Some(id @ (30..=36))) => {
                let world = world.clone();
                let name = name.clone();
                let result = match id {
                    30 => world_management::reset_icon(&self.saves, &world.folder),
                    31 => world_management::open_folder(&self.saves.join(&world.folder)),
                    32 => {
                        self.start_backup(world);
                        return Action::None;
                    }
                    33 => {
                        world_management::open_folder(&world_management::backups_path(&self.saves))
                    }
                    34 => {
                        self.set_mode(Mode::OptimizeConfirm {
                            world,
                            name,
                            erase_cache: false,
                        });
                        return Action::None;
                    }
                    35 => {
                        self.rename_world(&world.folder, &name);
                        return Action::None;
                    }
                    36 => {
                        self.return_to_list(Some(&world.folder));
                        return Action::None;
                    }
                    _ => return Action::None,
                };
                if let Err(error) = result {
                    self.failed(error);
                } else if id == 30 {
                    self.icons.borrow_mut().clear();
                }
                Action::None
            }
            (Mode::Edit { focused, .. }, None) => {
                *focused = y >= edit_top(h) + 39.0
                    && y < edit_top(h) + 59.0
                    && (x - (w / 2.0).floor()).abs() < 100.0;
                Action::None
            }
            (Mode::Delete { .. }, Some(37)) => {
                self.confirm_delete();
                Action::None
            }
            (Mode::Delete { .. }, Some(38)) => {
                self.escape();
                Action::None
            }
            (Mode::Recover { world, .. }, Some(90)) => {
                // attemptRestore: the world is backed up first (`makeBackupAndShowToast`), and the
                // restore runs once that is done.
                let world = world.clone();
                self.restore_after_backup = true;
                self.start_backup(world);
                Action::None
            }
            (Mode::Recovered { world, .. }, Some(92)) => {
                let world = world.clone();
                // A request's open keeps its return target through the recovery.
                match self.recover_return.take() {
                    Some(back) => self.play_from(world, back),
                    None => self.play(world),
                }
            }
            (Mode::Recover { .. } | Mode::Recovered { .. }, Some(91 | 93)) => {
                self.escape();
                Action::None
            }
            (Mode::Error { return_to, .. }, Some(39)) => {
                let back = *return_to.clone();
                self.set_mode(back);
                Action::None
            }
            // CreateWorldScreen.openGameRulesScreen over a copy of the rules.
            (Mode::Create { options, .. }, Some(29)) => {
                let rules = options
                    .rules
                    .copy_with_features(&options.enabled_features(&self.resources));
                *self.rules.get_mut() = Some(RulesScreen::for_creation(&rules));
                Action::None
            }
            // CreateBuffetWorldScreen for the single-biome preset.
            (
                Mode::Create {
                    name,
                    seed,
                    creative,
                    focus,
                    options,
                },
                Some(26),
            ) if options.world_type == crate::save::WorldPreset::SingleBiomeSurface => {
                let buffet = buffet::State::new(&self.resources, &options.single_biome);
                let mode = Mode::CreateBuffet {
                    name: name.clone(),
                    seed: seed.clone(),
                    creative: *creative,
                    focus: *focus,
                    options: options.clone(),
                    buffet,
                };
                self.set_mode(mode);
                Action::None
            }
            // CreateFlatWorldScreen for the flat preset.
            (
                Mode::Create {
                    name,
                    seed,
                    creative,
                    focus,
                    options,
                },
                Some(26),
            ) => {
                let packs = options.selected_packs(&self.resources, self.preset_data.as_deref());
                let pack_refs: Vec<&crate::datapack::DataPack> = packs.iter().collect();
                let flat =
                    flat::State::new(&self.resources, &pack_refs, options.flat_settings.clone());
                let mode = Mode::CreateFlat {
                    name: name.clone(),
                    seed: seed.clone(),
                    creative: *creative,
                    focus: *focus,
                    options: options.clone(),
                    flat,
                };
                self.set_mode(mode);
                Action::None
            }
            (
                Mode::Create {
                    creative, options, ..
                },
                Some(id),
            ) if !matches!(id, 21 | 22 | 30 | 31) => {
                options.press(id, creative);
                Action::None
            }
            // CreateWorldScreen.openExperimentsScreen: the feature packs the
            // jar ships, switched on or off.
            (Mode::Create { options, .. }, Some(30)) => {
                let flags = experiments::repository_flags(
                    &self.resources,
                    &options.data_packs,
                    &options.additional_data_packs,
                );
                *self.experiments.get_mut() = Some(experiments::ExperimentsScreen::new(flags));
                Action::None
            }
            (Mode::Create { .. }, Some(21)) => self.confirm_creation(),
            // ConfirmScreen: Yes creates the world, No (or Escape) goes back to Create New World.
            (Mode::ConfirmCreation { create }, Some(106)) => {
                // Not `set_mode`: a gated title defers the switch, and creation reads `self.mode`
                // now. The snapshot already went through `set_mode` when Create was shown.
                self.mode = (**create).clone();
                self.create_or_upload()
            }
            (Mode::ConfirmCreation { create }, Some(107)) => {
                let create = (**create).clone();
                self.set_mode(create);
                Action::None
            }
            (Mode::Create { options, .. }, Some(31)) => {
                if options.pack_dir.is_none() {
                    match crate::datapack::temp_folder() {
                        Ok(dir) => options.pack_dir = Some(dir),
                        Err(e) => {
                            log::warn!("Horizon: no folder for data packs: {e}");
                            return Action::None;
                        }
                    }
                }
                Action::DataPacks {
                    dir: options.pack_dir.clone().unwrap_or_default(),
                    selected: options.data_packs.clone(),
                }
            }
            (Mode::Create { .. }, Some(22)) => {
                self.cancel_create();
                Action::None
            }
            (Mode::Create { focus, options, .. }, None) => {
                *focus = create_world::field_at(w, h, options.tab, (x, y)).unwrap_or(2);
                Action::None
            }
            _ => Action::None,
        }
    }
}
