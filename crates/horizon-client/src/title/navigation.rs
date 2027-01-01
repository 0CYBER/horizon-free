use super::*;

/// The account-status fetch `poll_account` starts once per launch, at module
/// level so the game can still apply its result after the title has closed
/// (a player who joins before the fetch lands never polls the title again).
/// `poll_account`'s started flag keeps the production fetch single; the lock
/// lets a test land (and clear) a status without a real account session.
pub(super) static ACCOUNT_STATUS: std::sync::RwLock<Option<crate::ban_notice::AccountStatus>> =
    std::sync::RwLock::new(None);
pub(super) static ACCOUNT_FETCH_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(super) static ACCOUNT_NOTICES_QUEUED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn account_status() -> Option<crate::ban_notice::AccountStatus> {
    ACCOUNT_STATUS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(super) fn store_account_status(status: crate::ban_notice::AccountStatus) {
    *ACCOUNT_STATUS.write().unwrap_or_else(|e| e.into_inner()) = Some(status);
}

/// Land a fetched status in tests, as the fetch thread would.
#[cfg(any(test, feature = "test-account-status"))]
pub fn set_account_status_for_test(status: crate::ban_notice::AccountStatus) {
    store_account_status(status);
}

/// Forget the landed status in tests, so no later poll in the process applies it.
#[cfg(any(test, feature = "test-account-status"))]
pub fn clear_account_status_for_test() {
    *ACCOUNT_STATUS.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Apply the fetched account's social properties (`Minecraft`'s constructor:
/// the friends service and the `CHAT_FRIENDS_ONLY`/`CHAT_ALLOWED` user flags)
/// whenever the fetch has landed, from owner code that runs during play too.
/// Idempotent:
/// `social::init` starts once and the flag is a plain store.
pub fn apply_fetched_account_properties() {
    let Some(status) = account_status() else {
        return;
    };
    crate::social::init(
        status.properties.friends_enabled,
        status.properties.accept_friend_invites,
    );
    crate::social::set_chat_friends_only(status.properties.chat_friends_only);
    crate::social::set_chat_allowed(status.properties.chat_allowed);
}

impl Title {
    /// Retain additional repository sources across world-creation screens.
    pub fn set_additional_data_packs(
        &mut self,
        packs: std::sync::Arc<[std::sync::Arc<crate::datapack::DataPack>]>,
    ) {
        self.additional_data_packs = packs.clone();
        if let Mode::Create { options, .. } = &mut self.mode {
            options.set_additional_data_packs(packs);
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }
    /// `WorldSelectionList.handleLevelLoadFailure`: whether the saves folder could not be read,
    /// with its error screen opened.
    pub(super) fn saves_failed(&mut self) -> bool {
        let Err(error) = worlds::check_saves(&self.saves) else {
            return false;
        };
        log::error!("Couldn't load level list: {error}");
        self.set_mode(Mode::Error {
            message: lang::get_or(
                "selectWorld.load_folder_access",
                "Unable to read or access the folder where game worlds are saved!",
            ),
            return_to: Box::new(Mode::Main),
            alert: Some(Alert::SavesFolder),
        });
        true
    }
    /// Vanilla bypasses the selector when there are no saves.
    pub fn enter_singleplayer(&mut self) {
        if self.saves_failed() {
            return;
        }
        self.search.clear();
        self.search_focused = true;
        self.scroll.set(crate::ui::Scroll::default());
        let worlds = list_worlds(&self.saves);
        self.create_return_to_main = worlds.is_empty();
        self.create_recreated = false;
        self.set_mode(if worlds.is_empty() {
            self.new_world()
        } else {
            Mode::Select {
                worlds,
                selected: None,
            }
        });
    }
    /// Opens the multiplayer server list directly, without re-triggering
    /// `gated` screen hooks.
    pub fn open_multiplayer(&mut self) {
        self.apply_mode_direct(Mode::Multiplayer(crate::multiplayer::Screen::list(
            &self.saves,
        )));
    }
    /// Opens a title screen mode directly by its stable screen id (for
    /// `ScreenOpening::Vanilla` replacements, without re-firing `screen_opening`).
    /// Returns `false` if `id` is not a supported title target.
    pub fn open_by_id(&mut self, id: &str) -> bool {
        match id {
            "title" => {
                self.apply_mode_direct(Mode::Main);
                true
            }
            "world_select" => {
                self.search.clear();
                self.search_focused = true;
                self.scroll.set(crate::ui::Scroll::default());
                let worlds = list_worlds(&self.saves);
                self.create_return_to_main = worlds.is_empty();
                self.create_recreated = false;
                self.apply_mode_direct(Mode::Select {
                    worlds,
                    selected: None,
                });
                true
            }
            "world_create" => {
                self.create_return_to_main = true;
                self.create_recreated = false;
                let mode = self.new_world();
                self.apply_mode_direct(mode);
                true
            }
            "multiplayer" => {
                self.open_multiplayer();
                true
            }
            "add_server" => {
                self.apply_mode_direct(Mode::Multiplayer(crate::multiplayer::Screen::add_server()));
                true
            }
            "direct_connect" => {
                self.apply_mode_direct(Mode::Multiplayer(crate::multiplayer::Screen::direct()));
                true
            }
            _ => false,
        }
    }
    /// Multiplayer: TitleScreen.init opens SafetyScreen first, unless it was turned off.
    pub fn open_server_list(&mut self) {
        self.set_mode(if self.skip_multiplayer_warning {
            Mode::Multiplayer(crate::multiplayer::Screen::list(&self.saves))
        } else {
            Mode::MultiplayerWarning { check: false }
        });
    }
    /// Create New World from the main page (a native mod's `request_title`): the world generation data is read
    /// first, as the world list's Create button does (`preparing`), and its Cancel comes back to the main page.
    pub fn open_new_world(&mut self) {
        self.create_return_to_main = true;
        self.create_recreated = false;
        self.preparing = true;
    }
    /// Direct Connection's Join for `address` (a native mod's `request_title`): None for an address it would not
    /// join; otherwise the address is kept as the last direct one and the join is the game's to run.
    pub fn direct_join(&mut self, address: &str) -> Option<Action> {
        if !horizon_protocol::servers::is_valid_address(address) {
            return None;
        }
        // Direct Connection keeps what was typed for its next opening (`remember_direct_address`).
        self.last_server = address.to_owned();
        let address = crate::multiplayer::direct_address(address);
        crate::multiplayer::remember_direct_join(&self.saves, &address);
        Some(Action::Connect {
            address,
            lan: false,
            realm: false,
            server_name: None,
        })
    }
    pub(crate) fn new_world(&self) -> Mode {
        Mode::Create {
            name: lang::get_or("selectWorld.newWorld", "New World"),
            seed: String::new(),
            creative: false,
            focus: 0,
            options: WorldOptions {
                rules: crate::gamerules::GameRules::with_registry(self.rule_registry.clone(), &[]),
                ..WorldOptions::for_new_world()
            },
        }
    }
    /// WorldSelectionList.handleNewLevels: a singleplayer list that comes
    /// back empty (the last world deleted, say) opens a fresh Create New
    /// World, whose Cancel goes to the title screen.
    pub(super) fn return_to_list(&mut self, folder: Option<&str>) {
        if self.saves_failed() {
            return;
        }
        let worlds = list_worlds(&self.saves);
        *self.recent.borrow_mut() = None;
        if worlds.is_empty() {
            self.create_return_to_main = true;
            self.create_recreated = false;
            self.set_mode(self.new_world());
            return;
        }
        let selected = folder.and_then(|folder| {
            let filter = self.search.to_lowercase();
            worlds
                .iter()
                .position(|w| w.folder == folder && Self::matches_search(w, &filter))
        });
        self.set_mode(Mode::Select { worlds, selected });
    }
    /// Deletes the world `Mode::Delete` asks about and goes back to the
    /// refreshed list; a failure (the world is open elsewhere, say) leaves the
    /// world and shows the toast over that list. Returns the deleted world's row in
    /// the list before it went, for a layout that moves the selection there.
    pub(crate) fn confirm_delete(&mut self) -> Option<usize> {
        let Mode::Delete { world } = &self.mode else {
            return None;
        };
        let folder = world.folder.clone();
        let row = list_worlds(&self.saves)
            .iter()
            .position(|w| w.folder == folder);
        if let Err(error) = world_management::delete(&self.saves, &folder) {
            log::error!("Failed to delete world {folder}: {error}");
            self.pending_toast = Some(WorldToast::DeleteFailure(folder));
            self.return_to_list(None);
            return None;
        }
        self.return_to_list(None);
        self.icons.borrow_mut().clear();
        row
    }
    pub(super) fn cancel_create(&mut self) {
        if let Some(request) = self.realms_create.clone() {
            // `CreateWorldScreen.openFresh`'s cancel: the screen the reset screen was
            // opened from (the configuration screen, or the list for a new Realm).
            // The request, the reset screen's fetches and the temp pack folder
            // (`removeTempDataPackDir`) wait until Realms actually opens, so a
            // vetoed transition leaves the Create form intact.
            let pack_dir = if let Mode::Create { options, .. } = &self.mode {
                options.pack_dir.clone()
            } else {
                None
            };
            let screen = crate::realms::Screen::with_saves(Some(self.saves.clone()));
            self.set_mode_with_pending(
                Mode::Realms(screen),
                Some(PendingRealmsCreate::Cancel { request, pack_dir }),
            );
            return;
        }
        // removeTempDataPackDir.
        if let Mode::Create { options, .. } = &self.mode
            && let Some(dir) = &options.pack_dir
        {
            let _ = std::fs::remove_dir_all(dir);
        }
        if self.create_return_to_main {
            self.set_mode(Mode::Main);
        } else {
            self.return_to_list(None);
        }
    }
    /// `CreateWorldScreen.createWorldAndCleanup` when the data packs could not be copied into
    /// `folder`: the toast, and back to the screen Create World was opened from.
    pub fn pack_copy_failed(&mut self, folder: &str) {
        self.pending_toast = Some(WorldToast::PackCopyFailure(folder.to_owned()));
        self.cancel_create();
    }
    /// A press on the superflat screens: their list, share box or buttons.
    pub(super) fn flat_click(&mut self, x: f32, y: f32, size: (f32, f32), hit: Option<u8>) {
        match hit {
            Some(70) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.remove_selected();
                }
            }
            Some(71) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.open_presets();
                }
            }
            Some(72) => self.close_flat(true),
            Some(73) => self.close_flat(false),
            Some(74) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.apply_share();
                }
            }
            Some(75) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.back_to_layers();
                }
            }
            None => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat::click(flat, (x, y), size);
                }
            }
            _ => {}
        }
    }
    /// A press on the single-biome screen: its search box, list or buttons.
    pub(super) fn buffet_click(&mut self, x: f32, y: f32, size: (f32, f32), hit: Option<u8>) {
        match hit {
            Some(80) => self.close_buffet(true),
            Some(81) => self.close_buffet(false),
            None => {
                if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
                    buffet::click(buffet, (x, y), size);
                }
            }
            _ => {}
        }
    }
    /// Return to Create New World, keeping (`apply`) the chosen biome
    /// (`CreateBuffetWorldScreen`'s Done and Cancel).
    pub(super) fn close_buffet(&mut self, apply: bool) {
        // A clone: while the game gates the change, this screen shows until it applies.
        let mode = self.mode.clone();
        if let Mode::CreateBuffet {
            name,
            seed,
            creative,
            focus,
            mut options,
            buffet,
        } = mode
        {
            if apply {
                options.world_type = crate::save::WorldPreset::SingleBiomeSurface;
                options.single_biome = buffet.biome.clone();
                options.apply_builtin_overworld_edit();
            }
            self.set_mode(Mode::Create {
                name,
                seed,
                creative,
                focus,
                options,
            });
        }
    }
    /// Return to Create New World, keeping (`apply`) or dropping the layers.
    pub(super) fn close_flat(&mut self, apply: bool) {
        // A clone: while the game gates the change, this screen shows until it applies.
        let mode = self.mode.clone();
        if let Mode::CreateFlat {
            name,
            seed,
            creative,
            focus,
            mut options,
            flat,
        } = mode
        {
            if apply {
                options.world_type = crate::save::WorldPreset::Flat;
                options.flat_settings = Some(flat.settings);
                options.apply_builtin_overworld_edit();
            }
            self.set_mode(Mode::Create {
                name,
                seed,
                creative,
                focus,
                options,
            });
        }
    }
    /// `createWorld.preparing` is up: the world creation data is being read.
    pub fn preparing(&self) -> bool {
        self.preparing
    }
    /// The Create screen's chosen packs: the temp folder and the selected
    /// ids, for the worldgen data the preparing read loads.
    pub fn creation_packs(&self) -> Option<(Option<std::path::PathBuf>, Vec<String>)> {
        match &self.mode {
            Mode::Create { options, .. } => {
                Some((options.pack_dir.clone(), options.data_packs.clone()))
            }
            _ => None,
        }
    }
    /// The read finished: the flag goes, and the create screen opens — a
    /// fresh one entering from the world list, the one the player already
    /// filled in after the data packs changed (`openCreateWorldScreen`).
    pub fn finish_preparing(&mut self) {
        self.preparing = false;
        if !matches!(self.mode, Mode::Create { .. }) {
            self.create_recreated = false;
            self.set_mode(self.new_world());
        }
        if let Mode::Create { options, .. } = &mut self.mode {
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }
    /// The world's data pack selection, for the game to reoffer.
    pub fn data_packs(&self) -> Vec<String> {
        match &self.mode {
            Mode::Create { options, .. } => options.data_packs.clone(),
            _ => Vec::new(),
        }
    }
    /// The new world's pack folder, for the Data Packs screen to reopen.
    pub fn pack_dir(&self) -> Option<PathBuf> {
        match &self.mode {
            Mode::Create { options, .. } => options.pack_dir.clone(),
            _ => None,
        }
    }
    /// The Data Packs screen's Done (`tryApplyNewDataPacks`): a selection
    /// with feature packs asks for experimental features, so the confirm
    /// screen comes up first; anything else applies at once and the data
    /// is read again.
    pub fn offer_data_packs(&mut self, resources: &std::path::Path, ids: Vec<String>) {
        let experimental =
            crate::datapack::feature_repository(resources, &self.additional_data_packs)
                .into_iter()
                .any(|p| ids.contains(&p.id));
        if experimental {
            *self.confirm_experiments.get_mut() =
                Some(confirm_experiments::ConfirmExperimentsScreen::new(
                    resources,
                    &ids,
                    &self.additional_data_packs,
                ));
        } else {
            self.set_data_packs(ids);
            self.preparing = true;
        }
    }
    /// Whether the confirm screen declined: the Data Packs screen reopens.
    pub fn take_reopen_data_packs(&mut self) -> bool {
        std::mem::take(&mut self.reopen_data_packs)
    }
    /// `onAbort`: the Data Packs screen reopens with the selection and the
    /// folder it had (`take_reopen_data_packs` said it wants to).
    pub fn reopen_data_packs_action(&mut self) -> Option<Action> {
        if !self.take_reopen_data_packs() {
            return None;
        }
        let (dir, selected) = match &self.mode {
            Mode::Create { options, .. } => (
                options.pack_dir.clone().unwrap_or_default(),
                options.data_packs.clone(),
            ),
            _ => (Default::default(), Vec::new()),
        };
        Some(Action::DataPacks { dir, selected })
    }
    pub fn set_data_packs(&mut self, ids: Vec<String>) {
        if let Mode::Create { options, .. } = &mut self.mode {
            options.data_packs = ids;
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }

    /// A world that began to open and could not: the reason on the error screen, whose button
    /// leads to the title.
    pub fn world_failed_to_open(&mut self, reason: String) {
        self.set_mode(Mode::Error {
            message: reason,
            return_to: Box::new(Mode::Main),
            alert: None,
        });
    }

    pub fn failed(&mut self, error: impl std::fmt::Display) {
        let return_to = Box::new(self.mode.clone());
        self.set_mode(Mode::Error {
            message: error.to_string(),
            return_to,
            alert: None,
        });
    }

    /// A client-lib decision for the game to admit before applying it.
    pub fn take_pending_toast(&mut self) -> Option<crate::toasts::SystemToast> {
        let (title, message) = self.pending_toast.take()?.text();
        Some(crate::toasts::SystemToast::new(title, Some(message)))
    }
    /// Apply a toast accepted by the game's toast admission hook.
    pub fn apply_toast(&mut self, toast: crate::toasts::SystemToast) {
        self.toast = Some(toast);
    }
    /// `ToastManager.update` for the system toast: slides it in, keeps it
    /// for 5 s times the notification display time, slides it out. The
    /// sound of a new visibility (`Toast.Visibility`), if any.
    pub fn update_toast(&mut self, multiplier: f32) -> Option<&'static str> {
        let (sound, finished) = self.toast.as_mut()?.update(f64::from(multiplier));
        if finished {
            self.toast = None;
        }
        sound.map(|show| {
            if show {
                "minecraft:ui.toast.in"
            } else {
                "minecraft:ui.toast.out"
            }
        })
    }
    /// The server list's narration of LAN worlds found since the last call
    /// (`JoinMultiplayerScreen.tick`'s `updateNetworkServers`).
    pub fn lan_found_narrations(&self, size: (f32, f32)) -> Vec<Text> {
        match &self.mode {
            Mode::Multiplayer(screen) => screen.lan_found_narrations(size),
            _ => Vec::new(),
        }
    }
    /// Asks the saved servers for their status once the main screen shows, ahead of
    /// Multiplayer. An `online` session waits for an account `status` that allows it:
    /// `allows_multiplayer` is true until the fetch lands.
    pub(crate) fn prefetch_server_pings(
        &mut self,
        online: bool,
        status: Option<crate::ban_notice::AccountStatus>,
    ) {
        if online && !status.is_some_and(|status| status.allows_multiplayer()) {
            return;
        }
        if self.known_pings.is_none() && self.allows_multiplayer && matches!(self.mode, Mode::Main)
        {
            self.known_pings = Some(crate::multiplayer::prefetch_pings(&self.saves));
        }
    }
    /// Whether the system toast holds the `ToastManager`'s first slot.
    pub fn has_toast(&self) -> bool {
        self.toast.is_some()
    }
    /// The world a finished backup made before its upgrade opens next.
    /// The Realms screen's workers: a join that came back connects (`GetServerDetailsTask`
    /// handing over to `ConnectScreen`).
    pub(super) fn poll_realms(&mut self) {
        if let Mode::Realms(screen) = &mut self.mode
            && let crate::realms::Outcome::Connect(address) = screen.poll()
        {
            self.connect_request = Some(address);
        }
    }

    /// The server auto-reconnect retries now, once its countdown is over.
    pub fn due_retry(&mut self) -> Option<horizon_hooks::Reconnect> {
        match &mut self.mode {
            Mode::Multiplayer(screen) => screen.due_retry(),
            _ => None,
        }
    }
    pub(crate) fn remember_direct_address(&mut self) {
        if let Mode::Multiplayer(crate::multiplayer::Screen::Direct { address }) = &self.mode {
            self.last_server.clone_from(address);
        }
    }
    /// The selected server, a row up or down, if the server list is open with one selected.
    pub fn multiplayer_move_selected(&mut self, down: bool) -> bool {
        let Mode::Multiplayer(screen) = &mut self.mode else {
            return false;
        };
        screen.move_selected(down, &self.saves)
    }
    pub(crate) fn multiplayer_click(
        &mut self,
        hit: Option<u8>,
        x: f32,
        y: f32,
        size: (f32, f32),
    ) -> crate::multiplayer::Outcome {
        let Mode::Multiplayer(screen) = &mut self.mode else {
            return crate::multiplayer::Outcome::None;
        };
        match screen.click(hit, x, y, size, &self.saves) {
            crate::multiplayer::Outcome::Open(next) => {
                self.set_mode(Mode::Multiplayer(*next));
                crate::multiplayer::Outcome::None
            }
            outcome => outcome,
        }
    }
    /// A left press on the game rules (they need the atlas for text): whether
    /// it lands on a button, for its sound.
    pub fn press_rules(&mut self, atlas: &HudAtlas, cursor: (f32, f32), size: (f32, f32)) -> bool {
        let size = (size.0.ceil(), size.1.ceil());
        if self.confirm_experiments.borrow().is_some() {
            let click = self
                .confirm_experiments
                .borrow()
                .as_ref()
                .and_then(|s| s.click(atlas, cursor, size));
            match click {
                Some(confirm_experiments::Click::Details) => {
                    self.confirm_experiments
                        .borrow_mut()
                        .as_mut()
                        .unwrap()
                        .details = true;
                    return true;
                }
                Some(confirm_experiments::Click::Proceed) => {
                    let pending = self
                        .confirm_experiments
                        .borrow_mut()
                        .take()
                        .map(|s| s.pending);
                    // `tryApplyNewDataPacks` accepted: the packs apply, and
                    // their data is read again (`applyNewPackConfig`'s load
                    // screen).
                    if let Some(pending) = pending {
                        self.set_data_packs(pending);
                        self.preparing = true;
                    }
                    return true;
                }
                Some(confirm_experiments::Click::Back) => {
                    let screen = self.confirm_experiments.borrow();
                    let in_details = screen.as_ref().is_some_and(|s| s.details);
                    drop(screen);
                    if in_details {
                        self.confirm_experiments
                            .borrow_mut()
                            .as_mut()
                            .unwrap()
                            .details = false;
                    } else {
                        // `onAbort`: the confirm declines, the Data Packs
                        // screen reopens (the game side holds the folder).
                        self.confirm_experiments.borrow_mut().take();
                        self.reopen_data_packs = true;
                    }
                    return true;
                }
                None => return false,
            }
        }
        if self.experiments.borrow().is_some() {
            // A press that holds the scrollbar takes no switch and sounds
            // no button.
            if self
                .experiments
                .borrow()
                .as_ref()
                .is_some_and(|s| s.press_scroll(atlas, cursor, size))
            {
                return false;
            }
            let click = self
                .experiments
                .borrow()
                .as_ref()
                .and_then(|s| s.click(atlas, cursor, size));
            match click {
                // ExperimentsScreen: a switch only flips the screen's own
                // list; the selection is written back when Done is pressed.
                Some(experiments::Click::Switch(i)) => {
                    if let Some(f) = self
                        .experiments
                        .borrow_mut()
                        .as_mut()
                        .and_then(|s| s.flags.get_mut(i))
                    {
                        f.enabled = !f.enabled;
                    }
                    return true;
                }
                Some(experiments::Click::Outcome(outcome)) => {
                    // ExperimentsScreen.onDone: the other packs keep their
                    // order, the selected features are appended in reverse
                    // screen order. Cancel drops the switches.
                    if outcome == experiments::Outcome::Done
                        && let Mode::Create { options, .. } = &mut self.mode
                        && let Some(flags) = self.experiments.borrow().as_ref().map(|s| {
                            s.flags
                                .iter()
                                .map(|f| (f.id.clone(), f.enabled))
                                .collect::<Vec<_>>()
                        })
                    {
                        for (id, _) in &flags {
                            options.data_packs.retain(|p| p != id);
                        }
                        for (id, _) in flags.iter().rev().filter(|(_, e)| *e) {
                            options.data_packs.push(id.clone());
                        }
                    }
                    *self.experiments.get_mut() = None;
                    // `applyNewPackConfig`'s load screen: the data is read
                    // again for the packs the screen picked (Done only).
                    if outcome == experiments::Outcome::Done {
                        self.preparing = true;
                    }
                    return true;
                }
                None => return false,
            }
        }
        let Some(rules) = self.rules.get_mut() else {
            return false;
        };
        let sound = rules.clicks_button(atlas, cursor, size);
        let exit = rules.click(atlas, cursor, size);
        if let Some(exit) = exit {
            self.close_rules(exit);
        }
        sound
    }
    /// WorldCreationGameRulesScreen's exit callback: Done keeps the edited
    /// rules (`setGameRules`), Cancel drops them.
    pub(super) fn close_rules(&mut self, exit: Exit) {
        *self.rules.get_mut() = None;
        if let (Exit::Apply(changes), Mode::Create { options, .. }) = (exit, &mut self.mode) {
            options.rules = options
                .rules
                .copy_with_features(&options.enabled_features(&self.resources));
            for (name, value) in changes {
                options.rules.set(&name, value);
            }
        }
    }
    /// `Gui.buildInitialScreens`' chain: the next queued ban notice, else the title.
    pub(super) fn next_ban_notice(&mut self) {
        let mode = match self.ban_queue.pop_front() {
            Some(notice) => Mode::BanNotice(notice),
            None => Mode::Main,
        };
        self.set_mode(mode);
    }
    /// `DisconnectedScreen.init`: while the account may not play multiplayer, the disconnect
    /// screen's button is "Back to Title Screen" and opens the title, whatever its parent.
    pub fn disconnected_without_multiplayer(&mut self) {
        if !self.allows_multiplayer
            && let Mode::Multiplayer(crate::multiplayer::Screen::Disconnected { back, .. }) =
                &mut self.mode
        {
            *back = crate::multiplayer::DisconnectBack::NoMultiplayer;
        }
    }
    /// A Realm's disconnect screen's Back: `RealmsConnect.onlineScreen`, the Realms screen
    /// the player joined from. Its `lastScreen` is not the screen showing, so
    /// `redirectToPdpIfNoRealms` stays off. Through `set_mode`: a gated title asks for it.
    pub(super) fn open_realms_after_disconnect(&mut self) {
        self.set_mode(Mode::Realms(crate::realms::Screen::with_saves(Some(
            self.saves.clone(),
        ))));
    }
    /// The account fetches vanilla starts in `Minecraft`'s constructor
    /// (`userPropertiesFuture`, `profileFuture`), run once per launch on a thread, only
    /// for a real online session (offline and demo have none). Their result decides
    /// `allowsMultiplayer` and queues `Gui.addInitialScreens`' ban notices, which open
    /// as soon as the title is showing.
    pub(super) fn poll_account(&mut self) {
        use crate::ban_notice::initial_notices;
        use std::sync::atomic::Ordering;
        let Some(session) = crate::auth::current() else {
            return;
        };
        if !ACCOUNT_FETCH_STARTED.swap(true, Ordering::Relaxed) {
            let session = session.clone();
            let spawned = std::thread::Builder::new()
                .name("Account status".into())
                .spawn(move || {
                    store_account_status(crate::auth::fetch_account_status(&session));
                });
            if spawned.is_err() {
                log::warn!("Horizon: could not start the account status fetch");
            }
        }
        let Some(status) = account_status() else {
            return;
        };
        self.allows_multiplayer = status.allows_multiplayer();
        if let Some(reason) = status.multiplayer_disabled_reason() {
            self.multiplayer_disabled = reason;
        }
        self.disconnected_without_multiplayer();
        apply_fetched_account_properties();
        if !ACCOUNT_NOTICES_QUEUED.swap(true, Ordering::Relaxed) {
            self.ban_queue
                .extend(initial_notices(&status, &session.name));
        }
        if matches!(self.mode, Mode::Main) {
            self.next_ban_notice();
        }
    }
    pub fn escape(&mut self) {
        // GenericMessageScreen.shouldCloseOnEsc is false: the preparing
        // read takes no input, the player's options survive it.
        if self.preparing {
            return;
        }
        if let Some(screen) = self.confirm_experiments.get_mut() {
            // `DetailsScreen.onClose` goes back to the confirm screen, whose own declines.
            if screen.details {
                screen.details = false;
            } else {
                *self.confirm_experiments.get_mut() = None;
                self.reopen_data_packs = true;
            }
            return;
        }
        if self.experiments.get_mut().take().is_some() {
            return;
        }
        if let Some(rules) = self.rules.get_mut() {
            if let Some(exit) = rules.escape() {
                self.close_rules(exit);
            }
            return;
        }
        self.remember_direct_address();
        if let Mode::Multiplayer(screen) = &self.mode {
            match screen.escape(&self.saves) {
                crate::multiplayer::Outcome::Open(next) => {
                    self.set_mode(Mode::Multiplayer(*next));
                    return;
                }
                crate::multiplayer::Outcome::Realms => {
                    self.open_realms_after_disconnect();
                    return;
                }
                crate::multiplayer::Outcome::Worlds => {
                    self.enter_singleplayer();
                    return;
                }
                _ => {}
            }
        }
        if let Mode::Realms(screen) = &mut self.mode {
            let was_players = screen.players_tab_ready();
            if !screen.escape() {
                if was_players != screen.players_tab_ready() {
                    self.focused_button = None;
                }
                return;
            }
        }
        match &self.mode {
            // OptimizeWorldScreen: `shouldCloseOnEsc` is false; the Backup wait takes no input.
            Mode::Backup { .. } | Mode::Optimize { .. } => {}
            Mode::MissingMods { .. } => self.leave_closed_for_missing_mods(),
            // DatapackLoadFailureScreen: `shouldCloseOnEsc` is false; its alert's is true.
            Mode::DatapackFailure {
                safe_failed: false, ..
            } => {}
            Mode::DatapackFailure { folder, .. } => {
                let folder = folder.clone();
                self.back_from_world(&folder);
            }
            // BackupConfirmScreen.keyPressed: Escape runs `onCancel`, the Edit World screen again.
            Mode::OptimizeConfirm { world, name, .. } | Mode::AdoptBiomeRegions { world, name } => {
                self.edit_world(name.clone(), world.clone())
            }
            Mode::Edit { world, .. }
            | Mode::Delete { world }
            | Mode::Recover { world, .. }
            | Mode::Recovered { world, .. }
            | Mode::LowDiskSpace { world }
            | Mode::MissingBiomeRegions { world, .. }
            | Mode::BackupBeforeUpgrade { world, .. } => {
                let folder = world.folder.clone();
                self.back_from_world(&folder);
            }
            // ErrorScreen.shouldCloseOnEsc is false.
            Mode::Error {
                alert: Some(Alert::SavesFolder),
                ..
            } => {}
            Mode::Error { return_to, .. } => self.set_mode(*return_to.clone()),
            Mode::CreateFlat { .. } => {
                if matches!(&self.mode, Mode::CreateFlat { flat, .. } if flat.page == flat::Page::Presets)
                {
                    if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                        flat.back_to_layers();
                    }
                } else {
                    self.close_flat(false);
                }
            }
            Mode::CreateBuffet { .. } => self.close_buffet(false),
            Mode::CreatePreset { .. } => self.close_preset_editor(false),
            Mode::Create { .. } => self.cancel_create(),
            // ConfirmScreen.keyPressed: Escape answers no, back to Create New World.
            Mode::ConfirmCreation { create } => self.set_mode((**create).clone()),
            // Screen.keyPressed: Escape closes the screen, which fades out.
            Mode::Onboarding(_) => self.onboarding_close(),
            Mode::GraphicsApi(_) => self.escape_graphics_api(),
            // ConfirmScreen.keyPressed: Escape answers no, which runs `next`.
            Mode::BanNotice(_) => self.next_ban_notice(),
            _ => self.set_mode(Mode::Main),
        }
    }
    /// `JoinMultiplayerScreen.keyPressed`: F5 refreshes the server list as
    /// Refresh does (`refreshServerList`).
    pub fn refresh_servers(&mut self) {
        if let Mode::Multiplayer(screen @ crate::multiplayer::Screen::List { .. }) = &mut self.mode
        {
            *screen = crate::multiplayer::Screen::list(&self.saves);
            screen.keep_pings(&mut self.known_pings, false);
        }
    }
}
