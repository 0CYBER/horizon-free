// `/reload`, `/datapack` management commands, pack selection updates, and custom predicates.

impl Game<'_> {
    /// ReloadCommand: the message, then the (asynchronous) reload; returns 0. Asked inside a
    /// permission answer (a handler that reloads), the handler's service is out of the game: the
    /// mods' commands could not be rebuilt, and the functions would be admitted against the old
    /// ones. The whole reload waits for the next tick then (`run_deferred_reload`).
    pub(super) fn cmd_reload(&mut self) -> R<i32> {
        self.feedback(Text::translate("commands.reload.success", &[]));
        if self.permission_query_state.is_active() {
            log::warn!(
                "Horizon: a reload asked inside a permission answer is done at the next tick"
            );
            self.fns.reload_deferred = true;
            return Ok(0);
        }
        self.reload_datapacks(true, &self.level.enabled_features.clone())
            .map_err(Self::reload_failure)?;
        Ok(0)
    }

    /// The reload `cmd_reload` and the pack change `finish_pack_change` left for the next tick,
    /// once no permission answer runs. A failure is logged: the command that asked for it has
    /// already answered. Only the changes waiting when the drain starts are done, each taken off
    /// the front as it is done, so a change asked while one is applied is checked with the ones
    /// not done yet (`cmd_datapack`) and waits for the next drain.
    pub(in crate::game) fn run_deferred_reload(&mut self) {
        if self.permission_query_state.is_active() {
            return;
        }
        let quiet = Source {
            silent: true,
            ..self.server_source()
        };
        let waiting = self.fns.pack_changes_waiting.len();
        for _ in 0..waiting {
            if self.fns.pack_changes_waiting.is_empty() {
                break;
            }
            let (id, ctx) = self.fns.pack_changes_waiting.remove(0);
            if let Err(error) = self.with_source(quiet, |game| game.datapack_command(&id, &ctx)) {
                log::warn!(
                    "Horizon: the datapack change asked inside a permission answer failed: {}",
                    error.message.plain()
                );
            }
        }
        if !self.fns.reload_deferred {
            return;
        }
        self.fns.reload_deferred = false;
        if let Err(error) = self.reload_datapacks(true, &self.level.enabled_features.clone()) {
            log::warn!(
                "Horizon: the reload asked inside a permission answer failed: {}",
                Self::reload_failure(error).message.plain()
            );
        }
    }
    /// `PackLocationInfo.createChatLink`: the id decorated with its source
    /// (`pack.nameAndSource`, grey) in brackets, green when enabled.
    fn pack_link(&self, id: &str, enabled: bool) -> Text {
        let hint = if enabled { "disable" } else { "enable" };
        let style = text::Style {
            color: Some(if enabled { text::GREEN } else { text::RED }),
            click: Some(text::ClickEvent::SuggestCommand(format!(
                "/datapack {hint} \"{id}\""
            ))),
            ..text::Style::default()
        };
        let description = self
            .fns
            .packs
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| "Default data pack".to_owned(), |p| p.description());
        let style = text::Style {
            hover: Some(std::sync::Arc::new(Text::literal(format!(
                "{id}\n{description}"
            )))),
            ..style
        };
        let source = if id == "vanilla" {
            "pack.source.builtin"
        } else if self
            .fns
            .packs
            .iter()
            .any(|pack| pack.id == id && pack.is_feature())
        {
            "pack.source.feature"
        } else if self
            .fns
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .and_then(|pack| pack.selection.as_ref())
            .is_some_and(|info| info.source == horizon_client::pack_screen::Source::BuiltIn)
        {
            "pack.source.builtin"
        } else {
            "pack.source.world"
        };
        let name = Text::translate(
            "pack.nameAndSource",
            &[Text::literal(id), Text::translate(source, &[])],
        )
        .with_color(text::GRAY);
        bracketed(name).with_style(&style)
    }
    /// The selected packs, lowest priority first, the built-in `vanilla`
    /// pack at its place among the world's (`PackRepository.getSelectedIds`).
    fn selected_packs(&self) -> Vec<String> {
        if self.cmds.vanilla_disabled {
            return self.fns.enabled.clone();
        }
        self.with_vanilla()
    }
    /// The world's packs with `vanilla` at its place among them, selected or
    /// not: a disabled built-in pack keeps the place it had.
    fn with_vanilla(&self) -> Vec<String> {
        let mut selected = self.fns.enabled.clone();
        let at = self.fns.below_vanilla.min(selected.len());
        selected.insert(at, "vanilla".to_owned());
        selected
    }
    fn pack_selection(&self) -> PackSelection {
        PackSelection {
            enabled: self.fns.enabled.clone(),
            below_vanilla: self.fns.below_vanilla,
            vanilla_disabled: self.cmds.vanilla_disabled,
        }
    }
    fn restore_pack_selection(&mut self, previous: PackSelection) {
        self.fns.enabled = previous.enabled;
        self.fns.below_vanilla = previous.below_vanilla;
        self.cmds.vanilla_disabled = previous.vanilla_disabled;
    }
    /// Take a whole selection (`vanilla` among it or not) as the world's.
    fn set_selected_packs(&mut self, selected: Vec<String>) {
        let before = self.with_vanilla();
        let at = selected.iter().position(|id| id == "vanilla");
        self.cmds.vanilla_disabled = at.is_none();
        self.fns.enabled = selected.into_iter().filter(|id| id != "vanilla").collect();
        // Without `vanilla` in the new selection it keeps the place it had
        // among the packs still enabled.
        self.fns.below_vanilla = at.unwrap_or_else(|| {
            let before_at = before.iter().position(|id| id == "vanilla").unwrap_or(0);
            before[..before_at]
                .iter()
                .filter(|id| self.fns.enabled.contains(id))
                .count()
        });
    }
    /// `PackSelectionConfig` of a pack, for `Pack.Position.insert`: its
    /// default place and whether it is pinned there. The built-in pack's is
    /// `ServerPacksSource.VANILLA_SELECTION_CONFIG` (bottom, free to move).
    fn pack_selection_config(&self, id: &str) -> (horizon_client::packs::Position, bool) {
        use horizon_client::packs::Position;
        if id == "vanilla" {
            return (Position::Bottom, false);
        }
        self.fns
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .and_then(|pack| pack.selection.as_ref())
            .map_or((Position::Top, false), |info| (info.position, info.fixed))
    }
    /// `Pack.Position.insert` (not reversed): `id` goes at its default end of
    /// `list`, past the packs pinned at that end.
    fn default_pack_index(&self, list: &[String], id: &str) -> usize {
        use horizon_client::packs::Position;
        let (own, _) = self.pack_selection_config(id);
        let pinned = |p: &String| {
            let (position, fixed) = self.pack_selection_config(p);
            fixed && position == own
        };
        match own {
            Position::Bottom => list.iter().take_while(|p| pinned(p)).count(),
            Position::Top => list.len() - list.iter().rev().take_while(|p| pinned(p)).count(),
        }
    }
    /// `FileUtil.isPathPartPortable`: no trailing dot and no Windows device
    /// name (CON, PRN, AUX, NUL, COM and LPT with a digit from 1 to 9).
    fn is_portable_name(name: &str) -> bool {
        let stem = name.split('.').next().unwrap_or_default();
        let device = match stem.len() {
            3 => matches!(stem, "com" | "con" | "prn" | "aux" | "nul"),
            4 => matches!(&stem[..3], "com" | "lpt") && matches!(stem.as_bytes()[3], b'1'..=b'9'),
            _ => false,
        };
        !device && !name.ends_with('.')
    }
    /// `DataPackCommand.createPack`: a pack folder with its `data` folder and a
    /// `pack.mcmeta` in the world's datapacks folder.
    fn create_pack(&mut self, ctx: &Context) -> R<i32> {
        let id = match ctx.get("id") {
            Some(Arg::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let description = self.component_arg(ctx, "description")?;
        // FileUtil.isValidPathSegment: lowercase letters, digits, '-', '.' and '_'.
        let valid = !id.is_empty()
            && id != "."
            && id != ".."
            && id
                .chars()
                .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-' | '.' | '_'));
        if !valid {
            return Err(err("commands.datapack.create.invalid_name", &[&id]));
        }
        if !Self::is_portable_name(&id) {
            return Err(err("commands.datapack.create.invalid_full_name", &[&id]));
        }
        // Without a world there is no datapacks folder to write to.
        if self.world_root.as_os_str().is_empty() {
            return Err(err("commands.datapack.create.io_failure", &[&id]));
        }
        let datapacks = self.world_root.join("datapacks");
        let pack = datapacks.join(&id);
        if pack.exists() {
            return Err(err("commands.datapack.create.already_exists", &[&id]));
        }
        // The data pack version (SharedConstants), written as a bare major
        // number for both bounds, as vanilla does.
        let pack_format = horizon_core::version::DATA_PACK_FORMAT.0;
        let mcmeta = serde_json::json!({
            "pack": {
                "description": description.component(),
                "min_format": pack_format,
                "max_format": pack_format,
            }
        });
        let written = std::fs::create_dir_all(&datapacks)
            .and_then(|()| std::fs::create_dir(&pack))
            .and_then(|()| std::fs::create_dir(pack.join("data")))
            .and_then(|()| {
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    serde_json::to_string_pretty(&mcmeta).unwrap_or_default(),
                )
            });
        if written.is_err() {
            return Err(err("commands.datapack.create.io_failure", &[&id]));
        }
        self.feedback(Text::translate(
            "commands.datapack.create.success",
            &[Text::literal(id)],
        ));
        Ok(1)
    }
    fn missing_pack_features(&self, id: &str) -> Vec<String> {
        self.fns
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .map(|pack| {
                pack.features()
                    .into_iter()
                    .filter(|flag| !self.level.enabled_features.contains(flag))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// `/datapack`. An `enable` or `disable` asked inside a permission answer waits for the next
    /// tick, as `cmd_reload` does: its functions would be admitted against the old commands now.
    /// It is checked and answered now against the selection the changes already waiting make,
    /// while the live selection, which `list` shows, stays as it is.
    pub(super) fn cmd_datapack(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if !matches!(id, "datapack.enable" | "datapack.disable")
            || !self.permission_query_state.is_active()
        {
            return self.datapack_command(id, ctx);
        }
        let live = self.pack_selection();
        let waiting = std::mem::take(&mut self.fns.pack_changes_waiting);
        let quiet = Source {
            silent: true,
            ..self.command_source.unwrap_or_else(|| self.server_source())
        };
        for (id, ctx) in &waiting {
            let _ = self.with_source(quiet, |game| game.datapack_command(id, ctx));
        }
        let answer = self.datapack_command(id, ctx);
        self.fns.pack_changes_waiting = waiting;
        if answer.is_ok() {
            log::warn!(
                "Horizon: a datapack change asked inside a permission answer is done at the next tick"
            );
            self.fns
                .pack_changes_waiting
                .push((id.to_owned(), ctx.clone()));
        }
        self.restore_pack_selection(live);
        answer
    }
    fn datapack_command(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let name = match ctx.get("name") {
            Some(Arg::Str(n)) => Some(n.clone()),
            _ => None,
        };
        if id == "datapack.list" {
            // `DataPackCommand.listEnabledPacks`/`listAvailablePacks` start
            // with `repository.reload()`; enable and disable do not.
            self.rescan_pack_repository();
        }
        let selected = self.selected_packs();
        let previous = self.pack_selection();
        // `DataPackCommand.listAvailablePacks`: a feature pack the world's
        // features do not cover is not available.
        let available: Vec<String> = std::iter::once("vanilla".to_owned())
            .chain(self.fns.packs.iter().map(|p| p.id.clone()))
            .filter(|p| !selected.contains(p))
            .filter(|p| self.missing_pack_features(p).is_empty())
            .collect();
        match id {
            "datapack.create" => self.create_pack(ctx),
            "datapack.list" => {
                let want_enabled = ctx.has("enabled") || (!ctx.has("available"));
                let want_available = ctx.has("available") || (!ctx.has("enabled"));
                let mut total = 0;
                if want_enabled {
                    if selected.is_empty() {
                        self.feedback(Text::translate("commands.datapack.list.enabled.none", &[]));
                    } else {
                        let links: Vec<Text> =
                            selected.iter().map(|p| self.pack_link(p, true)).collect();
                        total += links.len();
                        self.feedback(Text::translate(
                            "commands.datapack.list.enabled.success",
                            &[
                                Text::literal(links.len().to_string()),
                                horizon_client::scoreboard_cmd::format_list(links),
                            ],
                        ));
                    }
                }
                if want_available {
                    if available.is_empty() {
                        self.feedback(Text::translate(
                            "commands.datapack.list.available.none",
                            &[],
                        ));
                    } else {
                        let links: Vec<Text> =
                            available.iter().map(|p| self.pack_link(p, false)).collect();
                        total += links.len();
                        self.feedback(Text::translate(
                            "commands.datapack.list.available.success",
                            &[
                                Text::literal(links.len().to_string()),
                                horizon_client::scoreboard_cmd::format_list(links),
                            ],
                        ));
                    }
                }
                Ok(total as i32)
            }
            "datapack.enable" => {
                let name = name.unwrap_or_default();
                self.datapack_arg(&name, true, &selected)?;
                // `DataPackCommand`'s inserters edit the whole selected list,
                // the built-in pack included.
                let mut list = selected.clone();
                let index = if ctx.has("first") {
                    0
                } else if let Some(Arg::Str(existing)) = ctx.get("existing") {
                    self.datapack_arg(existing, false, &selected)?;
                    let at = list.iter().position(|p| p == existing).unwrap_or(0);
                    if ctx.has("before") { at } else { at + 1 }
                } else if ctx.has("last") {
                    list.len()
                } else {
                    self.default_pack_index(&list, &name)
                };
                list.insert(index, name.clone());
                self.feedback(Text::translate(
                    "commands.datapack.modify.enable",
                    &[self.pack_link(&name, true)],
                ));
                self.set_selected_packs(list);
                self.finish_pack_change(previous)
            }
            _ => {
                let name = name.unwrap_or_default();
                self.datapack_arg(&name, false, &selected)?;
                if self
                    .fns
                    .packs
                    .iter()
                    .find(|pack| pack.id == name)
                    .and_then(|pack| pack.selection.as_ref())
                    .is_some_and(|info| info.required)
                {
                    return Err(err("horizon.datapack.required", &[&name]));
                }
                let mut list = selected.clone();
                list.retain(|p| p != &name);
                self.feedback(Text::translate(
                    "commands.datapack.modify.disable",
                    &[self.pack_link(&name, true)],
                ));
                self.set_selected_packs(list);
                self.finish_pack_change(previous)
            }
        }
    }
    /// `DataPackCommand.getPack`: the pack an argument names, refused when
    /// unknown, already in (`enabling`) or out of the selection, a feature
    /// pack whose flag stays on (`ERROR_CANNOT_DISABLE_FEATURE`, also for the
    /// `existing` pack of `before`/`after`), or asking for features the world
    /// lacks.
    fn datapack_arg(&self, id: &str, enabling: bool, selected: &[String]) -> R<()> {
        if id != "vanilla" && !self.fns.packs.iter().any(|p| p.id == id) {
            return Err(err("commands.datapack.unknown", &[&id]));
        }
        let enabled = selected.iter().any(|p| p == id);
        if enabling && enabled {
            return Err(err("commands.datapack.enable.failed", &[&id]));
        }
        if !enabling && !enabled {
            return Err(err("commands.datapack.disable.failed", &[&id]));
        }
        if !enabling
            && self
                .fns
                .packs
                .iter()
                .any(|pack| pack.id == id && pack.is_feature() && !pack.features().is_empty())
        {
            return Err(err("commands.datapack.disable.failed.feature", &[&id]));
        }
        let missing = self.missing_pack_features(id);
        if !missing.is_empty() {
            return Err(err(
                "commands.datapack.enable.failed.no_flags",
                &[&id, &missing.join(", ")],
            ));
        }
        Ok(())
    }
    /// `PackRepository.reload`: find the world's packs again
    /// (`discoverAvailable`, every pack finder) and keep the selected ones
    /// that are still there, with any required pack added
    /// (`rebuildSelected`). The loaded data stays until the next reload, so
    /// a selected pack keeps the copy it was loaded from.
    fn rescan_pack_repository(&mut self) {
        let additional = super::pack_finders::data_packs(&self.mods);
        let packs: Vec<Arc<DataPack>> = super::pack_finders::data_repository(
            &self.world_root,
            &self.options.resources,
            &additional,
        )
        .into_iter()
        .map(|pack| {
            self.fns
                .packs
                .iter()
                .find(|loaded| loaded.id == pack.id && self.fns.enabled.contains(&loaded.id))
                .cloned()
                .unwrap_or_else(|| Arc::new(pack))
        })
        .collect();
        // Rebuild with the built-in pack in the selection, so a required pack
        // added at the bottom lands under it and the packs below it stay
        // there (`PackRepository.rebuildSelected`).
        let (enabled, below_vanilla) =
            datapack::selected_split(packs.iter().map(Arc::as_ref), &self.with_vanilla());
        self.fns.enabled = enabled;
        self.fns.below_vanilla = below_vanilla;
        self.fns.packs = packs;
        // `/datapack enable` and `disable` suggest from the repository the
        // reload left (`getAvailablePacks`, `getSelectedPacks`).
        let selected = self.selected_packs();
        let vanilla_disabled = self.cmds.vanilla_disabled;
        let reg = &mut self.ui.registries;
        reg.datapacks_enabled = selected;
        reg.datapacks_disabled = self
            .fns
            .packs
            .iter()
            .filter(|p| !self.fns.enabled.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        if vanilla_disabled {
            reg.datapacks_disabled.insert(0, "vanilla".into());
        }
    }
    /// `ReloadCommand.reloadPacks`: no message of its own. It reloads the
    /// server's data as `/reload` does (`reload_datapacks`), the content
    /// tables with the functions.
    /// Applies the selection a `/datapack enable` or `disable` just made and answers the selected
    /// packs' count. Inside a permission answer the change is only checked (`cmd_datapack`).
    fn finish_pack_change(&mut self, previous: PackSelection) -> R<i32> {
        if !self.permission_query_state.is_active() {
            self.apply_pack_change(previous)?;
        }
        Ok(self.selected_packs().len() as i32)
    }
    fn apply_pack_change(&mut self, previous: PackSelection) -> R<()> {
        // One resolve for the store and the tables, as `/reload`'s is: the
        // timers already in memory stay, and none come back from disk
        // (`ServerFunctionManager` keeps its queue over a pack change).
        let additional = super::pack_finders::data_packs(&self.mods);
        let mut stack = pack_stack(
            &self.world_root,
            &self.options.resources,
            &self.pack.data_source,
            &self.pack.data_changes,
            self.cmds.vanilla_disabled,
            &self.level.enabled_features,
            &additional,
        );
        // Required packs may join the world's; rebuilding with the built-in
        // pack in the selection keeps it above the same ones it was, and a
        // required pack at the bottom lands under it.
        let (enabled, below_vanilla) =
            datapack::selected_split(stack.packs.iter().map(Arc::as_ref), &self.with_vanilla());
        stack.enabled = enabled;
        stack.below_vanilla = below_vanilla;
        let prepared = match self.prepare_pack_condition_reload(&stack) {
            Ok(prepared) => prepared,
            Err(error) => {
                log::error!("Failed to execute reload");
                self.restore_pack_selection(previous);
                return Err(Self::reload_failure(error));
            }
        };
        let root = self.options.resources.clone();
        let context = match self.prepare_loop_context(&root) {
            Ok(context) => context,
            Err(error) => {
                self.restore_pack_selection(previous);
                return Err(Self::reload_failure(ReloadStageError::DataSource(
                    error.to_string(),
                )));
            }
        };
        let prepared = self.apply_server_reload_callbacks(prepared);
        let world = match self.prepare_world_reload(&stack, &root) {
            Ok(world) => world,
            Err(error) => {
                self.restore_pack_selection(previous);
                return Err(Self::reload_failure(ReloadStageError::DataSource(
                    error.to_string(),
                )));
            }
        };
        self.install_loop_context(context);
        self.fns.packs = stack.packs.clone();
        self.fns.enabled = stack.enabled.clone();
        self.fns.below_vanilla = stack.below_vanilla;
        self.pack.additional_data = additional.into();
        self.record_pack_selection();
        self.fns.load_pending = true;
        self.install_world_tables(world);
        self.build_native_commands(&self.level.enabled_features.clone());
        self.apply_server_reload(prepared, &stack);
        self.run_native_advancement_grants();
        Ok(())
    }

    fn reload_failure(error: ReloadStageError) -> horizon_client::command::CommandError {
        log::warn!("Failed to execute reload: {error}");
        horizon_client::command::CommandError::new(
            Text::translate("commands.reload.failure", &[])
                .append(Text::literal(format!("\n{error}"))),
        )
    }

    // ---- predicates -------------------------------------------------------------------

    /// `ResourceOrIdArgument.getLootPredicate`: accept the inline or named
    /// predicate, then test it with the existing source entity and origin.
    pub(in crate::game) fn check_predicate(&mut self, id: &str) -> R<bool> {
        self.ensure_datapacks();
        // ResourceOrIdArgument retains either an inline value or a named id.
        // Both use the same evaluator and command-source context below.
        let json = if id.starts_with('{') {
            let (tag, _) = horizon_core::nbt::parse_snbt(id)
                .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
            horizon_client::scoreboard::tag_to_json(&tag)
        } else {
            self.fns.store.predicates.get(id).cloned().ok_or_else(|| {
                let id = if id.contains(':') {
                    id.to_string()
                } else {
                    format!("minecraft:{id}")
                };
                err(
                    "argument.resource_or_id.no_such_element",
                    &[&id, &"minecraft:predicate"],
                )
            })?
        };
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let view = source.entity.map(|t| {
            let scores = self.holder_name(t).map(|holder| {
                self.score
                    .board
                    .holder_scores(&holder)
                    .into_iter()
                    .map(|(objective, value)| (objective.name.clone(), value))
                    .collect()
            });
            let mut view = self.command_entity_view(t, &json);
            view.scores = scores;
            view
        });
        Ok(self.command_conditions_hold(&json, view.as_ref(), source.pos))
    }
}
