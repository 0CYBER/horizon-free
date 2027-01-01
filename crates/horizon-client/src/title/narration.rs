use super::*;

/// A translation for the narrator (`Component.translatable(key, args)`).
pub(crate) fn narration_text(key: &str, args: &[&str]) -> String {
    crate::screen_narrator::translate(key, args)
}

impl Title {
    /// The screen this mode is, as the narrator reads it: its id and
    /// `getNarrationMessage` (the title, or `joinForNarration(title, message)`
    /// for the confirm and alert screens). `None` for the screens that
    /// narrate themselves.
    pub(super) fn narration(&self) -> Option<crate::widgets::ScreenInfo> {
        use crate::widgets::{ScreenInfo, join_for_narration as join};
        let get = |key: &str, fallback: &str| lang::get_or(key, fallback);
        let info = match &self.mode {
            // TitleScreen: `narrator.screen.title`, not its (empty) title.
            Mode::Main => ScreenInfo::new("title", get("narrator.screen.title", "Title Screen")),
            Mode::Select { .. } => {
                ScreenInfo::new("select_world", get("selectWorld.title", "Select World"))
            }
            Mode::Create { .. } => ScreenInfo::new(
                "create_world",
                get("selectWorld.create", "Create New World"),
            ),
            Mode::CreatePreset { .. } => ScreenInfo::new(
                "world_preset_editor",
                lang::get("selectWorld.customizeType"),
            ),
            // PresetFlatWorldScreen over CreateFlatWorldScreen.
            Mode::CreateFlat { flat, .. } if flat.page == flat::Page::Presets => ScreenInfo::new(
                "create_world/flat/presets",
                get("createWorld.customize.presets.title", "Select a Preset"),
            ),
            Mode::CreateFlat { .. } => ScreenInfo::new(
                "create_world/flat",
                get(
                    "createWorld.customize.flat.title",
                    "Superflat Customization",
                ),
            ),
            Mode::CreateBuffet { .. } => ScreenInfo::new(
                "create_world/buffet",
                get(
                    "createWorld.customize.buffet.title",
                    "Single Biome Customization",
                ),
            ),
            Mode::Edit { .. } => {
                ScreenInfo::new("edit_world", get("selectWorld.edit.title", "Edit World"))
            }
            // EditWorldScreen.makeBackupAndShowToast: a GenericWaitingScreen.
            Mode::Backup { .. } => ScreenInfo::new(
                "backup",
                join(&[
                    &get("selectWorld.waitingForBackup.title", "Creating Backup"),
                    &get(
                        "selectWorld.waitingForBackup.message",
                        "Depending on the size of your world, this may take a while. Please do not close the game or shut off your device.",
                    ),
                ]),
            ),
            // BackupConfirmScreen narrates its title, the question.
            Mode::BackupBeforeUpgrade { downgrade, .. } => {
                let question = match downgrade {
                    Some(_) => get(
                        "selectWorld.backupQuestion.downgrade",
                        "Downgrading a world is not supported",
                    ),
                    None => get(
                        "selectWorld.backupQuestion.file_fixing_required",
                        "Create a backup before upgrading this world?",
                    ),
                };
                ScreenInfo::new("backup_confirm", question)
            }
            // EditWorldScreen's Optimize World: a BackupConfirmScreen, which
            // narrates its title.
            Mode::OptimizeConfirm { .. } => ScreenInfo::new(
                "optimize_confirm",
                get("optimizeWorld.confirm.title", "Optimize World"),
            ),
            Mode::Optimize { world } => ScreenInfo::new(
                "optimize_world",
                translate(
                    "optimizeWorld.title",
                    "Optimizing World '%s'",
                    &[&world.name],
                ),
            ),
            Mode::WorldRequest { world, mods } => ScreenInfo::new(
                "world_request",
                join(&[
                    &get("horizon.world_request.title", "Open a world for a mod?"),
                    &world_request_text(mods, world),
                ]),
            ),
            // confirmWorldCreation's ConfirmScreen: its title, then the question.
            Mode::ConfirmCreation { .. } => ScreenInfo::new(
                "world_create_confirm",
                join(&[
                    &get(
                        "selectWorld.warning.experimental.title",
                        "Warning! These settings are using experimental features",
                    ),
                    &get(
                        "selectWorld.warning.experimental.question",
                        "These settings are experimental and could one day stop working. Do you wish to proceed?",
                    ),
                ]),
            ),
            // openWorldCheckDiskSpace's ConfirmScreen.
            Mode::LowDiskSpace { .. } => ScreenInfo::new(
                "low_disk_space",
                join(&[
                    &get(
                        "selectWorld.warning.lowDiskSpace.title",
                        "Warning! Low disk space!",
                    ),
                    &get(
                        "selectWorld.warning.lowDiskSpace.description",
                        "There is not much space left on your device.
Running out of disk space while in game can lead to your world being damaged.",
                    ),
                ]),
            ),
            Mode::MissingBiomeRegions { missing, .. } => {
                missing_biome_regions::screen_info(missing)
            }
            Mode::MissingMods { missing, .. } => missing_mods::screen_info(missing),
            Mode::DatapackFailure { safe_failed, .. } => {
                datapack_failure::screen_info(*safe_failed)
            }
            Mode::AdoptBiomeRegions { .. } => edit_world::adopt_screen_info(),
            Mode::GraphicsApi(prompt) => graphics_api::screen_info(prompt),
            // AccessibilityOnboardingScreen narrates its title.
            Mode::Onboarding(_) => ScreenInfo::new(
                "accessibility_onboarding",
                get(
                    "accessibility.onboarding.screen.title",
                    "Welcome to Minecraft!

Would you like to enable the Narrator or visit the Accessibility Settings?",
                ),
            ),
            // BanNoticeScreens: a ConfirmLinkScreen, its title and message.
            Mode::BanNotice(notice) => {
                let now = chrono::Utc::now().timestamp_millis();
                ScreenInfo::new(
                    "ban_notice",
                    join(&[&notice.title().plain(), &notice.message(now).plain()]),
                )
            }
            Mode::Delete { world } => ScreenInfo::new(
                "delete_world",
                join(&[
                    &get(
                        "selectWorld.deleteQuestion",
                        "Are you sure you want to delete this world?",
                    ),
                    &translate(
                        "selectWorld.deleteWarning",
                        "'%s' will be lost forever! (A long time!)",
                        &[&world.name],
                    ),
                ]),
            ),
            Mode::Recover { world, .. } => {
                let message = format_translation(
                    &get(
                        "recover_world.message",
                        "The following issues occurred while trying to read world folder \"%s\".\nIt might be possible to restore the world from an older state or you can report this issue on the bug tracker.",
                    ),
                    &[Text::literal(world.folder.clone())],
                );
                ScreenInfo::new(
                    "recover_world",
                    join(&[
                        &get("recover_world.title", "Failed to load world"),
                        &message.plain(),
                    ]),
                )
            }
            Mode::Recovered { success, .. } => {
                let message = if *success {
                    get("recover_world.done.success", "Recovery was successful!")
                } else {
                    get(
                        "recover_world.done.failed",
                        "Failed to recover from previous state.",
                    )
                };
                ScreenInfo::new(
                    "recover_world/done",
                    join(&[&get("recover_world.done.title", "Recovery done"), &message]),
                )
            }
            Mode::Error { message, alert, .. } => {
                let title = match alert {
                    Some(Alert::Incompatible) => {
                        get("selectWorld.incompatible.title", "Incompatible version")
                    }
                    Some(Alert::Recreate) => {
                        get("selectWorld.recreate.error.title", "An error occurred!")
                    }
                    Some(Alert::Symlink) => get(
                        "symlink_warning.title.world",
                        "The world folder contains links",
                    ),
                    Some(Alert::SavesFolder) => {
                        get("selectWorld.unable_to_load", "Unable to load worlds")
                    }
                    None => get("selectWorld.access_failure", "Failed to access world"),
                };
                ScreenInfo::new("world_error", join(&[&title, message]))
            }
            // SafetyScreen: WarningScreen's narration, the header and the
            // message on the next line.
            Mode::MultiplayerWarning { .. } => ScreenInfo::new(
                "multiplayer_warning",
                format!(
                    "{}\n{}",
                    get(
                        "multiplayerWarning.header",
                        "Caution: Third-Party Online Play"
                    ),
                    get(
                        "multiplayerWarning.message",
                        "Caution: Online play is offered by third-party servers that are not owned, operated, or supervised by Mojang Studios or Microsoft. During online play, you may be exposed to unmoderated chat messages or other types of user-generated content that may not be suitable for everyone.",
                    ),
                ),
            ),
            Mode::Realms(screen) => {
                let info = ScreenInfo::new("realms", lang::get("menu.online"));
                // `AbstractSelectionList.updateNarration`: the selected entry is a
                // widget line under the screen title.
                match screen.narration() {
                    Some(text) => info.element(crate::widgets::ElementType::Title, 1, text),
                    None => info,
                }
            }
            Mode::Multiplayer(_) => return None,
        };
        Some(info)
    }

    /// A button's narration: `gui.narrate.button` of its label, or the icon
    /// buttons' own message and tooltip, in the order the screen adds them.
    pub(super) fn button_narration(&self, b: &Button) -> crate::widgets::Narratable {
        use crate::widgets::Narratable;
        let rect = [b.x, b.y, b.w, 20.0];
        match &self.mode {
            Mode::Main => {}
            Mode::Create {
                creative, options, ..
            } => return create_world::button_narration(b, *creative, options),
            Mode::Multiplayer(screen) => {
                return screen.button_narration(b.id, rect, &b.label, b.enabled);
            }
            _ => return Narratable::button(b.label.clone(), rect, b.enabled),
        }
        // CommonButtons and FriendsButton narrate their `.narration`, and
        // read their tooltip as a hint.
        let icon = |narration: &str| {
            let named = Narratable::named(narration_text(narration, &[]), rect, b.enabled);
            match self.button_tooltip(b.id) {
                Some(tooltip) => named.hint(narration_text(tooltip, &[])),
                None => named,
            }
        };
        let narratable = match b.id {
            5 => icon("gui.friends.open.narration"),
            6 => icon("options.language.narration"),
            7 => icon("accessibility.onboarding.accessibility.button.narration"),
            // `Tooltip.updateNarration`: the reason multiplayer is off, as a hint.
            _ => match self.button_tooltip(b.id) {
                Some(tooltip) => Narratable::button(b.label.clone(), rect, b.enabled)
                    .hint(narration_text(tooltip, &[])),
                None => Narratable::button(b.label.clone(), rect, b.enabled),
            },
        };
        // TitleScreen.init adds the icon row after Minecraft Realms and before
        // Options... and Quit Game, which Horizon draws first.
        narratable.order(match b.id {
            5..=7 => 1,
            2 | 3 => 2,
            _ => 0,
        })
    }

    /// The `Tooltip` vanilla sets on a button of the open screen, as its key:
    /// `CommonButtons.language` and `accessibility` on the title's icon row and
    /// the onboarding screen, and `FriendsButton` while friends are available
    /// (always, for Horizon's Join a Friend), and
    /// `TitleScreen.createNormalMenuOptions`' reason on Multiplayer and Minecraft
    /// Realms while multiplayer is off (drawn on the disabled buttons too).
    pub(super) fn button_tooltip(&self, id: u8) -> Option<&'static str> {
        match (&self.mode, id) {
            (Mode::Main, 4 | 8) if !self.allows_multiplayer => Some(self.multiplayer_disabled),
            (Mode::Main, 5) => Some("gui.friends.open.tooltip"),
            (Mode::Main, 6) | (Mode::Onboarding(_), onboarding::LANGUAGE) => {
                Some("options.language.tooltip")
            }
            (Mode::Main, 7) | (Mode::Onboarding(_), onboarding::ACCESSIBILITY) => {
                Some("options.accessibility.tooltip")
            }
            // RecoverWorldDataScreen's NO_FALLBACK_TOOLTIP, on the disabled button.
            (Mode::Recover { issues, .. }, 90) if issues[0].is_none() || issues[1].is_some() => {
                Some("recover_world.no_fallback")
            }
            _ => None,
        }
    }

    /// The tooltip of a world's icon (drawn with the row, as vanilla does) or, for a
    /// world that needs its files upgraded first, of the Play, Edit and Re-Create
    /// buttons (`SelectWorldScreen.updateButtonStatus`).
    pub(super) fn select_tooltip(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        size: (f32, f32),
        hovered_icon: Option<&WorldEntry>,
        selected: Option<&WorldEntry>,
    ) {
        let red = |key: &str| Text::translate(key, &[]).with_color(crate::text::RED);
        if let Some(world) = hovered_icon {
            let lines = if world.corrupted {
                Vec::new()
            } else if world.locked {
                atlas.font.split(&red("selectWorld.locked"), 175.0)
            } else if world.manual_conversion {
                atlas
                    .font
                    .split(&red("selectWorld.conversion.tooltip"), 175.0)
            } else if world.incompatible.is_some() {
                atlas
                    .font
                    .split(&red("selectWorld.incompatible.tooltip"), 175.0)
            } else if world.downgrade {
                vec![
                    red("selectWorld.tooltip.fromNewerVersion1"),
                    red("selectWorld.tooltip.fromNewerVersion2"),
                ]
            } else {
                Vec::new()
            };
            crate::ui::tooltip(batch, atlas, &lines, cursor);
            return;
        }
        if !selected.is_some_and(|w| w.file_fixing) {
            return;
        }
        let (x, y) = cursor;
        let hovered = self
            .buttons(size.0, size.1)
            .into_iter()
            .find(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + 20.0);
        let key = match hovered.map(|b| b.id) {
            Some(10) => "selectWorld.requiresFileFixingTooltip.play",
            Some(13) => "selectWorld.requiresFileFixingTooltip.edit",
            Some(15) => "selectWorld.requiresFileFixingTooltip.recreate",
            _ => return,
        };
        let lines = atlas.font.split(&Text::translate(key, &[]), 170.0);
        crate::ui::tooltip(batch, atlas, &lines, cursor);
    }
}
