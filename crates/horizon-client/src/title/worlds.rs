use super::*;

/// Native world metadata has no `level.dat_old` to recover from: only a whole-world backup brings
/// it back, whether the world was picked from the list or opened directly.
pub(super) fn native_recovery_message(folder: &str, issue: &crate::save::DatIssue) -> String {
    let why = match issue {
        crate::save::DatIssue::Missing => "level.dat is missing",
        crate::save::DatIssue::Unreadable(why) => why.as_str(),
    };
    format!("Failed to load native world \"{folder}\": {why}. Restore a whole-world backup.")
}

pub(super) fn edit_top(h: f32) -> f32 {
    ((h.ceil() - 234.0) / 2.0).floor()
}
pub(crate) fn confirm_top(h: f32, lines: usize) -> f32 {
    ((h.ceil() - 61.0 - lines as f32 * 9.0) / 2.0).floor()
}
/// RecoverWorldDataScreen's column (title, message, issues, the restore row
/// and Back, 8 apart, centred on the screen) with `lines` lines of message
/// and issues: where the restore row starts.
pub(super) fn recover_buttons_top(h: f32, lines: usize) -> f32 {
    let text = lines as f32 * 9.0;
    let top = ((h.ceil() - (9.0 + 8.0 + text + 8.0 + 8.0 + 20.0 + 8.0 + 20.0)) / 2.0).trunc();
    top + 9.0 + 8.0 + text + 8.0 + 8.0
}
/// `RecoverWorldDataScreen.buildInfo`: "State from <date>: " and the file's
/// issue; nothing for a level.dat_old that is just missing.
pub(super) fn recover_info(
    dir: &Path,
    old: bool,
    issue: Option<&crate::save::DatIssue>,
) -> Option<Text> {
    use crate::save::DatIssue;
    if old && issue == Some(&DatIssue::Missing) {
        return None;
    }
    let file = if old {
        dir.join("level.dat_old")
    } else {
        crate::save::level_dat_path(dir)
    };
    let date = match std::fs::metadata(file).and_then(|m| m.modified()) {
        Ok(time) => {
            let date: chrono::DateTime<chrono::Local> = time.into();
            date.format("%d/%m/%Y, %H:%M").to_string()
        }
        Err(_) => lang::get_or("recover_world.state_entry.unknown", "unknown"),
    };
    let state = format_translation(
        &lang::get_or("recover_world.state_entry", "State from %s: "),
        &[Text::colored(date, GRAY)],
    );
    let issue = match issue {
        None => Text::colored(lang::get_or("recover_world.issue.none", "No issues"), GREEN),
        Some(DatIssue::Missing) => Text::colored(
            lang::get_or("recover_world.issue.missing_file", "Missing file"),
            RED,
        ),
        Some(DatIssue::Unreadable(why)) => Text::colored(why.clone(), RED),
    };
    Some(Text::empty().append(state).append(issue))
}
/// ChatFormatting GRAY, GREEN and RED.
pub(super) const GRAY: u32 = 0xAAAAAA;
pub(super) const GREEN: u32 = 0x55FF55;
pub(super) const RED: u32 = 0xFF5555;
/// `RecoverWorldDataScreen.collectIssue` for level.dat and level.dat_old.
pub(super) fn recover_issues(dir: &Path) -> [Option<crate::save::DatIssue>; 2] {
    [
        crate::save::level_dat_issue(dir, false),
        crate::save::level_dat_issue(dir, true),
    ]
}

/// `WorldOptions.parseSeed`, as `WorldCreationUiState.updateSeed` calls it: `String.trim`
/// (chars `<= ' '` only), `Long.parseLong` (any Unicode decimal digit), else the text's
/// `String.hashCode`. The same function reads `server.properties`' `level-seed`.
pub fn parse_seed(text: &str) -> Option<i64> {
    horizon_server_files::properties::parse_seed(text)
}
/// `LevelStorageSource.findLevelCandidates`' failure: a saves folder that exists has to list.
pub(super) fn check_saves(saves: &Path) -> std::io::Result<()> {
    match std::fs::read_dir(saves) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
pub fn list_worlds(saves: &Path) -> Vec<WorldEntry> {
    let mut worlds: Vec<WorldEntry> = std::fs::read_dir(saves)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let folder = e.file_name().to_string_lossy().into_owned();
            read_world(&e.path(), folder)
        })
        .collect();
    worlds.sort_by_key(|w| std::cmp::Reverse(w.modified));
    worlds
}
/// The save in `path` (a folder under `saves`, named `folder`) as the title's list shows it, read on its own:
/// None unless the folder holds a level.dat or a level.dat_old.
pub(super) fn read_world(path: &Path, folder: String) -> Option<WorldEntry> {
    // findLevelCandidates: a folder with a level.dat or a level.dat_old.
    let file = |name: &str| {
        std::fs::metadata(path.join(name))
            .ok()
            .filter(|m| m.is_file())
    };
    // getFileModificationTime: level.dat's, else level.dat_old's.
    let file = if crate::save::is_native_world(path) {
        file(crate::save::NATIVE_LEVEL).or_else(|| file("level.dat"))?
    } else {
        file("level.dat").or_else(|| file("level.dat_old"))?
    };
    let modified = file.modified().unwrap_or(std::time::UNIX_EPOCH);
    // readLevelSummary reads level.dat alone; when it fails the world is
    // still listed, as a CorruptedLevelSummary named after its folder.
    let level = Level::read_summary(path);
    let root = crate::save::read_current_level_dat(path);
    let (Some(level), Some(root)) = (level, root) else {
        return Some(WorldEntry::corrupted(folder, modified));
    };
    let data = root.get("Data")?;
    let modified = match data.get("LastPlayed") {
        // Past the year 9999 it can't be a time an edited or corrupt level.dat meant, and a huge
        // value overflows `SystemTime` on Windows: the file's time stands in, as for a negative one.
        Some(horizon_core::nbt::Tag::Long(millis @ 0..=253_402_300_799_999)) => {
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(*millis as u64)
        }
        _ => modified,
    };
    Some(WorldEntry {
        folder,
        name: level.name,
        game_mode: level.game_mode,
        hardcore: level.hardcore,
        modified,
        commands: matches!(data.get("allowCommands"), Some(horizon_core::nbt::Tag::Byte(v)) if *v != 0),
        version: data
            .get("Version")
            .and_then(|v| v.get("Name"))
            .and_then(|v| match v {
                horizon_core::nbt::Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            })
            .unwrap_or_else(|| lang::get_or("selectWorld.versionUnknown", "Unknown")),
        locked: crate::save::SessionLock::is_locked(path),
        manual_conversion: crate::save::level_data_version(data) == Some(19132),
        corrupted: false,
        incompatible: crate::save::incompatible_version(path),
        file_fixing: crate::save::needs_file_fixes(path),
        downgrade: crate::save::downgraded_from(path).is_some(),
        experimental: experimental_features(data),
    })
}
/// `FeatureFlags.isExperimental` of `LevelStorageSource.parseFeatureFlagsFromSummary`:
/// level.dat's `enabled_features` name a known flag other than `minecraft:vanilla`
/// (unknown names are dropped).
pub(super) fn experimental_features(data: &horizon_core::nbt::Tag) -> bool {
    let Some(horizon_core::nbt::Tag::List(flags)) = data.get("enabled_features") else {
        return false;
    };
    flags.iter().any(|flag| {
        let horizon_core::nbt::Tag::String(name) = flag else {
            return false;
        };
        experimental_flag(&name.to_string_lossy())
    })
}
/// A flag `FeatureFlags.isExperimental` counts: one registered in `FeatureFlags.REGISTRY`
/// other than `minecraft:vanilla` (`VANILLA_SET`). Unknown names are no flag at all.
pub fn experimental_flag(name: &str) -> bool {
    const EXPERIMENTAL: [&str; 3] = [
        "minecraft:trade_rebalance",
        "minecraft:redstone_experiments",
        "minecraft:minecart_improvements",
    ];
    let id = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    EXPERIMENTAL.contains(&id.as_str())
}
/// LevelSummary.createInfo: a hardcore world's mode in red (CommonColors.RED),
/// else `gameMode.` + its GameType name, then commands and the version.
pub(super) fn world_info(world: &WorldEntry) -> crate::text::Text {
    // LevelSummary.createInfo: a locked world says so in red (ChatFormatting.RED).
    if world.locked {
        return crate::text::Text::colored(
            lang::get_or(
                "selectWorld.locked",
                "Locked by another running instance of Minecraft.",
            ),
            0xFF5555,
        );
    }
    if world.manual_conversion {
        return crate::text::Text::colored(
            lang::get_or("selectWorld.conversion", "Must be converted!"),
            crate::text::RED,
        );
    }
    // LevelSummary.createInfo: a world from another series says so in red.
    if let Some(version) = &world.incompatible {
        let version = if version.is_empty() {
            lang::get_or("selectWorld.versionUnknown", "unknown")
        } else {
            version.clone()
        };
        return crate::text::Text::colored(
            translate(
                "selectWorld.incompatible.info",
                "Incompatible version: %s",
                &[&version],
            ),
            crate::text::RED,
        );
    }
    // CorruptedLevelSummary.INFO: recover_world.warning in red (-65536).
    if world.corrupted {
        return crate::text::Text::colored(
            lang::get_or("recover_world.warning", "Failed to load world summary"),
            0xFF0000,
        );
    }
    let mode = if world.hardcore {
        crate::text::Text::colored(lang::get_or("gameMode.hardcore", "Hardcore Mode"), 0xFF0000)
    } else {
        let (key, fallback) = match world.game_mode {
            1 => ("gameMode.creative", "Creative Mode"),
            2 => ("gameMode.adventure", "Adventure Mode"),
            3 => ("gameMode.spectator", "Spectator Mode"),
            _ => ("gameMode.survival", "Survival Mode"),
        };
        crate::text::Text::literal(lang::get_or(key, fallback))
    };
    let commands = if world.commands {
        format!(", {}", lang::get_or("selectWorld.commands", "Commands"))
    } else {
        String::new()
    };
    // An experimental world says so in yellow (ChatFormatting.YELLOW).
    let (mode, commands) = if world.experimental {
        let mode = mode
            .append(crate::text::Text::literal(format!("{commands}, ")))
            .append(crate::text::Text::colored(
                lang::get_or("selectWorld.experimental", "Experimental"),
                0xFFFF55,
            ));
        (mode, String::new())
    } else {
        (mode, commands)
    };
    // A world that asks for a backup shows its version in italics, red when downgrading.
    let version = crate::text::Text::literal(world.version.clone());
    let version = if !world.should_backup() {
        version
    } else if world.downgrade {
        version.with_color(crate::text::RED)
    } else {
        version.italic()
    };
    mode.append(crate::text::Text::literal(format!(
        "{commands}, {} ",
        lang::get_or("selectWorld.version", "Version:"),
    )))
    .append(version)
}

/// `WorldListEntry.getNarration`: "Selected: Selected <name>, last played:
/// <date>, <info>" (the date as `Date.toString` writes it).
pub(super) fn world_narration(world: &WorldEntry) -> String {
    let date: chrono::DateTime<chrono::Local> = world.modified.into();
    let date = date.format("%a %b %d %H:%M:%S %Z %Y").to_string();
    let info = world_info(world).plain();
    let entry = narration_text("narrator.select.world_info", &[&world.name, &date, &info]);
    // A locked world's info already says so (LevelSummary.createInfo), and
    // getNarration adds it again.
    let entry = if world.locked {
        crate::widgets::join_for_narration(&[&entry, &narration_text("selectWorld.locked", &[])])
    } else {
        entry
    };
    let entry = if world.experimental {
        crate::widgets::join_for_narration(&[
            &entry,
            &lang::get_or("selectWorld.experimental", "Experimental"),
        ])
    } else {
        entry
    };
    narration_text("narrator.select", &[&entry])
}

/// Whether `saves/<folder>` is a save as the title's list sees it (a level.dat or level.dat_old), with no
/// containment check: ordinary Play meets a link out of `saves/` at its own symlink alert.
pub fn is_save_folder(saves: &Path, folder: &str) -> bool {
    read_world(&saves.join(folder), folder.to_owned()).is_some()
}
/// The save `folder` names under `saves`, for a native mod's request: a world as the title's list sees
/// it (`list_worlds`: a level.dat or level.dat_old in the folder), whose folder resolves inside `saves`,
/// so a link pointing out of it does not count. Nothing is created: a folder that is not a save is None.
pub fn world_request_entry(saves: &Path, folder: &str) -> Option<WorldEntry> {
    let (Ok(root), Ok(dir)) = (
        std::fs::canonicalize(saves),
        std::fs::canonicalize(saves.join(folder)),
    ) else {
        return None;
    };
    if !dir.is_dir() || dir == root || !dir.starts_with(&root) {
        return None;
    }
    read_world(&saves.join(folder), folder.to_owned())
}
/// The question of `Mode::WorldRequest`: the mod, then the save by its name and folder.
pub(super) fn world_request_text(mods: &str, world: &WorldEntry) -> String {
    translate(
        "horizon.world_request.message",
        "%s asks to open the world \"%s\" (saves/%s).",
        &[&mods, &world.name, &world.folder],
    )
}
/// Where the question of `Mode::WorldRequest` lays out in a viewport `w` by `h` GUI pixels: its title, the
/// message in the `top..bottom` area (which scrolls when the message is longer), and the row of Yes and No at
/// `buttons_y`, each `button_w` wide, left edges `yes_x` and `no_x`. The row stays inside the viewport whatever
/// the message holds, and in a viewport narrower than two full buttons the buttons narrow instead of leaving it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WorldRequestLayout {
    pub(crate) title_y: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
    pub(crate) buttons_y: f32,
    pub(crate) button_w: f32,
    pub(crate) yes_x: f32,
    pub(crate) no_x: f32,
}
pub(crate) fn world_request_layout((w, h): (f32, f32)) -> WorldRequestLayout {
    let top = 36.0;
    let buttons_y = h.ceil() - 52.0;
    let centre = (w.ceil() / 2.0).floor();
    // Two buttons 4 apart around the centre, 6 from the edges at the narrowest, 150 wide when there is room.
    let button_w = (centre - 6.0).clamp(20.0, 150.0);
    WorldRequestLayout {
        title_y: 12.0,
        top,
        bottom: (buttons_y - 8.0).max(top + 9.0),
        buttons_y,
        button_w,
        yes_x: centre - 2.0 - button_w,
        no_x: centre + 2.0,
    }
}
/// How far the question's message is drawn up, in pixels, for a scroll amount: exact, so that the last line
/// of a message that does not fill whole lines still reaches the bottom of its area.
pub(crate) fn world_request_offset(amount: f32) -> f32 {
    amount.floor()
}

impl Title {
    /// The server the Realms screen joins once its address came back.
    pub fn take_connect_request(&mut self) -> Option<Action> {
        let address = self.connect_request.take()?;
        Some(Action::Connect {
            address,
            lan: false,
            realm: true,
            server_name: None,
        })
    }
    pub fn take_open_request(&mut self) -> Option<String> {
        self.open_request.take()
    }
    /// The title's turn for a native mod's request (`request_world`) on the main page: asks the player
    /// whether `mods` may open `folder`. Returns false, and changes nothing, when `folder` is not an
    /// existing save any more or never was one.
    pub fn ask_world_request(&mut self, folder: &str, mods: String) -> bool {
        let Some(world) = world_request_entry(&self.saves, folder) else {
            return false;
        };
        self.request_folder = None;
        self.set_mode(Mode::WorldRequest { world, mods });
        self.scroll.set(Default::default());
        true
    }
    /// Yes of `Mode::WorldRequest`: the save is looked up again. The same save as the question named opens
    /// through Play's own checks (`play_from`), whose alerts return to the main page. A save replaced since
    /// the question is asked again with its fresh details, and one that is gone returns to the main page;
    /// neither opens anything, and nothing is created.
    pub(super) fn answer_world_request(&mut self) -> Action {
        let Mode::WorldRequest { world: shown, mods } = &self.mode else {
            return Action::None;
        };
        let (shown, mods) = (shown.clone(), mods.clone());
        match world_request_entry(&self.saves, &shown.folder) {
            Some(fresh) if fresh.is_same_save(&shown) => {
                self.set_mode(Mode::Main);
                self.request_folder = Some(fresh.folder.clone());
                self.recover_return = Some(Mode::Main);
                let action = self.play_from(fresh, Mode::Main);
                if matches!(action, Action::Play { .. }) {
                    self.request_folder = None;
                }
                action
            }
            Some(fresh) => {
                self.set_mode(Mode::WorldRequest { world: fresh, mods });
                self.scroll.set(Default::default());
                Action::None
            }
            None => {
                self.set_mode(Mode::Main);
                Action::None
            }
        }
    }
    /// Back from a world's question or recovery screen: the world list with the world selected, or, for the
    /// save a native mod's request is taking through Play's checks, the main page.
    pub(super) fn back_from_world(&mut self, folder: &str) {
        if self.request_folder.as_deref() == Some(folder) {
            self.set_mode(Mode::Main);
        } else {
            self.return_to_list(Some(folder));
        }
    }
    /// Why [`Self::open_recover`] refuses `folder` with an error instead of opening it or
    /// offering RecoverWorldDataScreen: an unfinished chunk storage conversion, or native level
    /// data that does not read.
    pub fn open_refusal(&self, folder: &str) -> Option<String> {
        let dir = self.saves.join(folder);
        if let Err(error) = crate::save::require_no_conversion_journal(&dir) {
            return Some(error.to_string());
        }
        let issue = crate::save::level_data_needs_recovery(&dir)?;
        crate::save::is_native_world(&dir).then(|| native_recovery_message(folder, &issue))
    }
    /// `WorldOpenFlows.openWorldLoadLevelData` for a world opened without the list (the control
    /// socket): level data that does not read shows RecoverWorldDataScreen. False when the world
    /// reads and opens as usual.
    pub fn open_recover(&mut self, folder: &str) -> bool {
        if let Some(message) = self.open_refusal(folder) {
            self.set_mode(Mode::Error {
                message,
                return_to: Box::new(Mode::Main),
                alert: None,
            });
            return true;
        }
        let dir = self.saves.join(folder);
        let Some(issue) = crate::save::level_data_needs_recovery(&dir) else {
            return false;
        };
        let world = list_worlds(&self.saves)
            .into_iter()
            .find(|w| w.folder == folder)
            .unwrap_or_else(|| {
                WorldEntry::corrupted(folder.to_owned(), std::time::SystemTime::now())
            });
        let issues = [Some(issue), crate::save::level_dat_issue(&dir, true)];
        self.set_mode(Mode::Recover { world, issues });
        true
    }
    /// `WorldOpenFlows.openWorld`: a world that can't be locked, as one another
    /// instance has open, stays closed behind `onWorldAccessFailure`
    /// (`createWorldAccess`); then `openWorldCheckVersionCompatibility`: a world from
    /// another series is an alert, one whose file fixes are due or that a newer version
    /// saved asks for a backup first; any other opens at once.
    pub(super) fn play(&mut self, world: WorldEntry) -> Action {
        self.recover_return = None;
        let back = self.mode.clone();
        self.play_from(world, back)
    }
    /// `NoticeWithLinkScreen.createWorldSymlinkWarningScreen`, closing to `return_to`.
    pub(super) fn warn_of_symlinks(&mut self, return_to: Mode) {
        self.set_mode(Mode::Error {
            message: translate(
                "symlink_warning.message.world",
                "You are trying to open a world whose folder holds links to other files. That can be a risk to the rest of your files, so the world stays closed. Learn more at %s.",
                &[&crate::options_ui::SYMLINK_HELP],
            ),
            return_to: Box::new(return_to),
            alert: Some(Alert::Symlink),
        });
    }
    /// `play`, with `return_to` as the main page an alert returns to (a request's Yes returns to Main, not to
    /// its question).
    pub(super) fn play_from(&mut self, world: WorldEntry, return_to: Mode) -> Action {
        // A request or Continue after recovery can reach Play without the list's buttons.
        if world.locked || world.manual_conversion {
            return Action::None;
        }
        // `LevelStorageSource.validateAndCreateAccess`: a world folder holding
        // a symbolic link is refused before an access is made over it, and
        // `WorldOpenFlows.createWorldAccess` puts the symlink warning where
        // the world would have gone. A folder whose links cannot be checked
        // is refused too — no access is made over a folder of unknown links —
        // but as vanilla routes that io failure: the access-failure toast,
        // not the symlink warning.
        match world_management::symlinks(&self.saves, &world.folder) {
            Ok(links) if links.is_empty() => {}
            Ok(_) => {
                self.warn_of_symlinks(return_to);
                return Action::None;
            }
            Err(_) => {
                self.pending_toast = Some(WorldToast::AccessFailure(world.folder));
                return Action::None;
            }
        }
        if let Err(error) =
            crate::save::require_no_conversion_journal(&self.saves.join(&world.folder))
        {
            self.set_mode(Mode::Error {
                message: error.to_string(),
                return_to: Box::new(return_to),
                alert: None,
            });
            return Action::None;
        }
        if crate::save::SessionLock::acquire(&self.saves.join(&world.folder)).is_err() {
            self.pending_toast = Some(WorldToast::AccessFailure(world.folder));
            return Action::None;
        }
        // openWorldLoadLevelData: a level.dat that does not read opens
        // RecoverWorldDataScreen instead of the world.
        let dir = self.saves.join(&world.folder);
        match crate::save::level_dat_version(&dir, false) {
            Err(issue) => {
                if crate::save::is_native_world(&dir) {
                    self.set_mode(Mode::Error {
                        message: native_recovery_message(&world.folder, &issue),
                        return_to: Box::new(return_to),
                        alert: None,
                    });
                    return Action::None;
                }
                let issues = [Some(issue), crate::save::level_dat_issue(&dir, true)];
                self.set_mode(Mode::Recover { world, issues });
                return Action::None;
            }
            // Continue still carries the corrupted entry from before level.dat_old was restored.
            Ok(19132) => {
                self.back_from_world(&world.folder);
                return Action::None;
            }
            Ok(_) => {}
        }
        // openWorldCheckVersionCompatibility: a world from another series is an AlertScreen.
        if let Some(version) = crate::save::incompatible_version(&self.saves.join(&world.folder)) {
            let version = if version.is_empty() {
                lang::get_or("selectWorld.versionUnknown", "unknown")
            } else {
                version
            };
            self.set_mode(Mode::Error {
                message: translate(
                    "selectWorld.incompatible.description",
                    "This world cannot be opened in this version.\nIt was last played in version %s.",
                    &[&version],
                ),
                return_to: Box::new(return_to),
                alert: Some(Alert::Incompatible),
            });
            return Action::None;
        }
        if crate::save::needs_file_fixes(&self.saves.join(&world.folder)) {
            self.set_mode(Mode::BackupBeforeUpgrade {
                world,
                downgrade: None,
                stem: None,
            });
            return Action::None;
        }
        // BackupStatus.DOWNGRADE: a world from a newer version asks for a backup too.
        if let Some(version) = crate::save::downgraded_from(&self.saves.join(&world.folder)) {
            let version = if version.is_empty() {
                lang::get_or("selectWorld.versionUnknown", "unknown")
            } else {
                version
            };
            self.set_mode(Mode::BackupBeforeUpgrade {
                world,
                downgrade: Some(version),
                stem: None,
            });
            return Action::None;
        }
        self.after_prompt(world, false)
    }
    /// What `WorldOpenFlows` does once a world's version questions are answered:
    /// `openWorldCheckWorldStemCompatibility` (unless `stem_asked`: its backup question was
    /// the one just answered), then `openWorldCheckDiskSpace`, then the load.
    pub(super) fn after_prompt(&mut self, world: WorldEntry, stem_asked: bool) -> Action {
        let dir = self.saves.join(&world.folder);
        // The generator settings of a world that still needs its file fixes are read as the
        // fixes will leave them (`world_gen_settings`), so its question comes with this open.
        if !stem_asked {
            let issue = if crate::save::is_old_customized_world(&dir) {
                Some(StemIssue::Customized)
            } else if !self.skip_experimental_warning && crate::save::world_gen_unstable(&dir) {
                Some(StemIssue::Experimental)
            } else {
                None
            };
            if let Some(stem) = issue {
                self.set_mode(Mode::BackupBeforeUpgrade {
                    world,
                    downgrade: None,
                    stem: Some(stem),
                });
                return Action::None;
            }
        }
        if self.ask_missing_biome_regions(&world) {
            return Action::None;
        }
        self.check_disk_space(world)
    }
    /// `RecoverWorldDataScreen.attemptRestore`: with level.dat still broken and
    /// level.dat_old readable, level.dat_old takes level.dat's place
    /// (`restoreLevelDataFromOld`); anything else is a failure.
    pub(super) fn attempt_restore(&mut self, world: WorldEntry) {
        let dir = self.saves.join(&world.folder);
        let issues = recover_issues(&dir);
        let success = issues[0].is_some()
            && issues[1].is_none()
            && crate::save::restore_level_data_from_old(&dir);
        if !success {
            log::error!(
                "Failed to recover world, files not as expected. level.dat: {:?}, level.dat_old: {:?}",
                issues[0],
                issues[1]
            );
        }
        *self.recent.borrow_mut() = None;
        self.set_mode(Mode::Recovered { world, success });
    }
    /// Keep a converter out from the format check through the optional backup,
    /// the upgrader's last write and the final level.dat update.
    pub(super) fn lock_for_optimize(&mut self, world: &WorldEntry) -> Option<Arc<SessionLock>> {
        let lock = world_management::world_path(&self.saves, &world.folder).and_then(|dir| {
            let lock = SessionLock::acquire(&dir)?;
            horizon_world::world_storage::require_anvil(&dir, "optimize world")?;
            Ok(Arc::new(lock))
        });
        match lock {
            Ok(lock) => Some(lock),
            Err(error) => {
                self.set_mode(Mode::Error {
                    message: error.to_string(),
                    return_to: Box::new(Mode::Main),
                    alert: None,
                });
                None
            }
        }
    }
    /// `OptimizeWorldScreen.create`: a world that still needs its file fixes, whose level data
    /// does not read, or whose enabled data packs' stems do not load can't be optimized (vanilla
    /// logs `Failed to load datapacks, can't optimize world` and `setScreen(null)`, the main menu
    /// here). A world that loads is stamped at the current version here (`saveDataTags`), before
    /// the upgrader runs, so cancelling or stopping part way leaves it stamped.
    pub(super) fn begin_optimize(&mut self, world: WorldEntry, erase_cache: bool) {
        if let Some(lock) = self.lock_for_optimize(&world) {
            self.start_locked_optimize(world, erase_cache, lock);
        }
    }
    pub(super) fn start_locked_optimize(
        &mut self,
        world: WorldEntry,
        erase_cache: bool,
        lock: Arc<SessionLock>,
    ) {
        let dir = self.saves.join(&world.folder);
        // `getUnfixedDataTagWithFallback`: level.dat_old stands in for a level.dat that does not read.
        crate::save::fall_back_to_level_dat_old(&dir);
        if crate::save::needs_file_fixes(&dir)
            || crate::save::level_data_needs_recovery(&dir).is_some()
        {
            eprintln!("Failed to load datapacks, can't optimize world");
            self.set_mode(Mode::Main);
            return;
        }
        if let Err(why) = crate::save::optimize_datapack_load(&dir, &self.resources) {
            eprintln!("Failed to load datapacks, can't optimize world: {why}");
            self.set_mode(Mode::Main);
            return;
        }
        // `saveDataTags`: level.dat at the current version before the run starts.
        if let Err(e) = horizon_world::datafix::files::fix_world_files(&dir) {
            eprintln!("Failed to load datapacks, can't optimize world: {e}");
            self.set_mode(Mode::Main);
            return;
        }
        let levels = world_upgrader::world_dimensions(&dir);
        self.optimize = Some((WorldUpgrader::new(&dir, levels, erase_cache, false), lock));
        self.set_mode(Mode::Optimize { world });
    }
    /// `OptimizeWorldScreen.tick`: a finished upgrader ends the screen with `true`.
    pub(super) fn poll_optimize(&mut self) {
        if matches!(self.mode, Mode::Optimize { .. })
            && self
                .optimize
                .as_ref()
                .is_some_and(|(upgrader, _)| upgrader.is_finished())
        {
            self.end_optimize();
        }
    }
    /// The callback of `OptimizeWorldScreen`, then `removed()` (cancel and close the upgrader):
    /// back to the refreshed world list.
    pub(super) fn end_optimize(&mut self) {
        let Mode::Optimize { world } = &self.mode else {
            return;
        };
        let folder = world.folder.clone();
        self.return_to_list(Some(&folder));
    }
    /// `OptimizeWorldScreen.extractRenderState`.
    pub(super) fn draw_optimize(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        w: f32,
        h: f32,
        name: &str,
    ) {
        let Some((upgrader, _)) = &self.optimize else {
            return;
        };
        let grey = rgba(160, 160, 160, 255);
        centered(
            atlas,
            batch,
            &translate("optimizeWorld.title", "Optimizing World '%s'", &[&name]),
            20.0,
            u32::MAX,
        );
        let (x0, x1) = ((w / 2.0).floor() - 150.0, (w / 2.0).floor() + 150.0);
        let y0 = (h.ceil() / 4.0).floor() + 100.0;
        let y1 = y0 + 10.0;
        let key = upgrader.status_key();
        centered(
            atlas,
            batch,
            &lang::get_or(&key, status_fallback(&key)),
            y0 - 9.0 - 2.0,
            grey,
        );
        if upgrader.total_chunks() <= 0 {
            return;
        }
        batch.fill(
            atlas,
            x0 - 1.0,
            y0 - 1.0,
            x1 - x0 + 2.0,
            y1 - y0 + 2.0,
            rgba(0, 0, 0, 255),
        );
        for (i, (key, fallback, value)) in [
            (
                "optimizeWorld.info.converted",
                "Upgraded chunks: %s",
                upgrader.converted(),
            ),
            (
                "optimizeWorld.info.skipped",
                "Skipped chunks: %s",
                upgrader.skipped(),
            ),
            (
                "optimizeWorld.info.total",
                "Total chunks: %s",
                upgrader.total_chunks(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            batch.text(
                atlas,
                &translate(key, fallback, &[&value]),
                x0,
                40.0 + 12.0 * i as f32,
                grey,
                true,
            );
        }
        let mut progress = 0.0;
        for level in upgrader.levels() {
            let length = (upgrader.dimension_progress(level) * (x1 - x0)).floor();
            batch.fill(
                atlas,
                x0 + progress,
                y0,
                length,
                y1 - y0,
                dimension_color(level),
            );
            progress += length;
        }
        let done = upgrader.converted() + upgrader.skipped();
        let counter = translate(
            "optimizeWorld.progress.counter",
            "%s / %s",
            &[&done, &upgrader.total_chunks()],
        );
        let percent = translate(
            "optimizeWorld.progress.percentage",
            "%s%%",
            &[&((upgrader.total_progress() * 100.0).floor() as i32)],
        );
        centered(atlas, batch, &counter, y0 + 2.0 * 9.0 + 2.0, grey);
        centered(atlas, batch, &percent, y0 + 1.0, grey);
    }
    pub(super) fn start_backup(&mut self, world: WorldEntry) {
        let (send, receive) = mpsc::channel();
        let saves = self.saves.clone();
        let folder = world.folder.clone();
        // A dropped title screen must not unlock the world under the backup worker.
        let lock = self
            .optimize_after_backup
            .as_ref()
            .map(|(_, lock)| lock.clone());
        std::thread::spawn(move || {
            let result = world_management::backup_with_session(&saves, &folder, lock)
                .map_err(|e| e.to_string());
            let _ = send.send(result);
        });
        self.backup_shown.set(false);
        self.backup = Some(receive);
        self.set_mode(Mode::Backup { world });
    }
    pub(super) fn icon(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        world: &WorldEntry,
        slot: usize,
        x: f32,
        y: f32,
    ) {
        let path = self.saves.join(&world.folder).join("icon.png");
        let mut icons = self.icons.borrow_mut();
        let pixels = if let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) {
            let cached = icons
                .entry(path.clone())
                .or_insert_with(|| (std::time::UNIX_EPOCH, None));
            if cached.0 != modified {
                *cached = (
                    modified,
                    crate::hud::decode(&path)
                        .ok()
                        .filter(|(w, h, _)| *w == 64 && *h == 64)
                        .map(|(_, _, p)| p),
                );
            }
            cached.1.as_ref()
        } else {
            None
        };
        let sprite = format!("horizon/world-icon{slot}");
        if let Some(pixels) = pixels
            && let Some(rect) = atlas.sprites.get(&sprite)
        {
            batch.patches.push(crate::font::Patch {
                x: (rect.u0 * atlas.width as f32).round() as u32,
                y: (rect.v0 * atlas.height as f32).round() as u32,
                width: 64,
                height: 64,
                rgba: pixels.clone(),
            });
            batch.sprite_scaled(atlas, &sprite, x, y, 32.0, 32.0, u32::MAX);
        } else {
            batch.sprite_scaled(atlas, "misc/unknown_server", x, y, 32.0, 32.0, u32::MAX);
        }
    }
    /// The worlds, newest first, cached for two seconds (drawn every frame).
    /// Saves changed behind the screens' back (agent control renamed or deleted a world): the
    /// list shows them again.
    pub fn worlds_changed(&mut self) {
        if matches!(self.mode, Mode::Select { .. }) {
            self.return_to_list(None);
        }
        *self.recent.borrow_mut() = None;
    }
    pub fn recent_worlds(&self) -> Vec<WorldEntry> {
        let mut recent = self.recent.borrow_mut();
        match &*recent {
            Some((at, worlds)) if at.elapsed().as_secs() < 2 => worlds.clone(),
            _ => {
                let worlds = list_worlds(&self.saves);
                *recent = Some((std::time::Instant::now(), worlds.clone()));
                worlds
            }
        }
    }
    /// Create New World: the folder name and options (FileUtil.findAvailableName).
    pub fn create_action(&self) -> Action {
        let Mode::Create {
            name,
            seed,
            creative,
            options,
            ..
        } = &self.mode
        else {
            return Action::None;
        };
        Action::Create {
            folder: self.target_folder(name),
            name: name.clone(),
            seed: parse_seed(seed),
            creative: *creative,
            options: options.clone(),
        }
    }
    /// `CreateWorldScreen.onCreate`'s `WorldOpenFlows.confirmWorldCreation`: the world's
    /// lifecycle is experimental when its enabled flags are (`FeatureFlags.isExperimental`) or
    /// its registries are not stable (the options' `registries_unstable`). An experimental
    /// world asks before it is created when it was re-created or its registries are not stable
    /// (`skipWarning` otherwise); anything else is created at once. Only data codecs make a
    /// lifecycle deprecated, which Horizon's packs never report, so the deprecated warning has
    /// no case.
    pub(super) fn confirm_creation(&mut self) -> Action {
        let Mode::Create { options, .. } = &self.mode else {
            return Action::None;
        };
        let registries_unstable = options.registries_unstable(&self.resources);
        let experimental = registries_unstable
            || (options.enabled_features(&self.resources).iter())
                .any(|flag| experimental_flag(flag));
        let skip_warning = !self.create_recreated && !registries_unstable;
        if skip_warning || !experimental {
            return self.create_or_upload();
        }
        let create = Box::new(self.mode.clone());
        self.set_mode(Mode::ConfirmCreation { create });
        Action::None
    }
    /// Create New World's Create: a local world normally; while the Realms screen's
    /// Generate New World tile asked for the screen, its settings go back to that screen
    /// and upload there (`RealmsCreateWorldFlow.createWorld`), no local world made.
    pub(super) fn create_or_upload(&mut self) -> Action {
        // Cloned, not taken: the request is consumed only when the Realms
        // transition is admitted (see `PendingRealmsCreate::Upload`).
        let Some(request) = self.realms_create.clone() else {
            return self.create_action();
        };
        let Mode::Create {
            name,
            seed,
            creative,
            options,
            ..
        } = &self.mode
        else {
            return Action::None;
        };
        let (name, seed, creative, options) =
            (name.clone(), seed.clone(), *creative, options.clone());
        let enabled_features = options.enabled_features(&self.resources);
        // The DataPackConfig the screen chose, as `prepare_world` builds it for a
        // local world: the built-in and feature packs left out, and the world
        // packs of the Create World folder left unselected (`install` moves them
        // into the uploaded world, so their ids are read here while the folder
        // is still there).
        let mut disabled: Vec<String> = std::iter::once("vanilla".to_owned())
            .chain(
                crate::datapack::feature_packs(&self.resources)
                    .iter()
                    .map(|pack| pack.id.clone()),
            )
            .filter(|id| !options.data_packs.contains(id))
            .collect();
        if let Some(dir) = options.pack_dir.as_deref() {
            disabled.extend(
                horizon_client::packs::folder(dir, horizon_core::version::DATA_PACK_FORMAT)
                    .into_iter()
                    .map(|p| p.id)
                    .filter(|id| !options.data_packs.contains(id)),
            );
        }
        // `WorldOptions.randomSeed` when no seed was entered.
        let seed = parse_seed(&seed).unwrap_or_else(|| {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            (t ^ (t >> 29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) as i64
        });
        let mut level = Level {
            name,
            seed,
            creative,
            day_time: 0,
            health: 20.0,
            food: 20,
            saturation: 5.0,
            ..Level::default()
        };
        level.hardcore = options.hardcore;
        level.difficulty = DIFFICULTIES[options.difficulty()].into();
        level.allow_commands = Some(options.commands(creative));
        level.enabled_features = enabled_features.clone().into();
        level.game_rules = options
            .rules
            .copy_with_features(&enabled_features)
            .by_name();
        let world = crate::realms::CreatedWorld {
            level,
            world_gen: options.world_gen(),
            flat_settings: options.flat_settings(),
            dimensions: options.dimensions(),
            single_biome: options.single_biome().map(str::to_owned),
            data_packs: (options.data_packs.clone(), disabled),
            pack_dir: options.pack_dir.clone(),
        };
        let screen = crate::realms::Screen::with_saves(Some(self.saves.clone()));
        // The upload worker starts only once Realms opens: a vetoed
        // transition keeps the request and the Create form, with no worker.
        self.set_mode_with_pending(
            Mode::Realms(screen),
            Some(PendingRealmsCreate::Upload { request, world }),
        );
        Action::None
    }
    /// The folder a new world named `name` gets (`findResultFolder`).
    pub(super) fn target_folder(&self, name: &str) -> String {
        let new_world = lang::get_or("selectWorld.newWorld", "New World");
        world_folder::result_folder(name, &new_world, |f| self.saves.join(f).exists())
    }
}
