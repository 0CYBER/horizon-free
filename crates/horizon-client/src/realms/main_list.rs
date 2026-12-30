use super::*;

impl Screen {
    pub fn new() -> Self {
        Self::with_saves(None)
    }

    /// The screen with the game's `saves` folder, which `RealmsSelectFileToUploadScreen`
    /// lists (`new RealmsSelectFileToUploadScreen` reads the level list).
    pub fn with_saves(saves: Option<PathBuf>) -> Self {
        // `SkinManager`'s cache under the game directory (`assets/skins`).
        let skin_root = saves
            .as_ref()
            .and_then(|saves| saves.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("assets/skins");
        let mut screen = Self {
            state: FetchState::Unauthenticated,
            subscreen: SubScreen::Main,
            selected: None,
            joining: None,
            leaving: None,
            last_click: None,
            saves,
            news_link: None,
            news_job: None,
            news_unread: false,
            pending_invites: 0,
            pending_invites_job: None,
            join_width: std::cell::Cell::new(90.0),
            pdp_row: None,
            list_clicked: false,
            link_buttons: std::cell::Cell::new([(0.0, 0.0); 3]),
            terms_link: std::cell::Cell::new([0.0; 4]),
            notifications: Vec::new(),
            notifications_job: None,
            handled_seen: Vec::new(),
            dismiss_job: None,
            notice_rects: std::cell::Cell::new([[0.0; 4]; 2]),
            notice_height: std::cell::Cell::new(0.0),
            notice_buttons: std::cell::Cell::new([[0.0; 4]; 2]),
            popup_buttons: std::cell::Cell::new([[0.0; 4]; 2]),
            main_scroll: crate::ui::Scroll::default(),
            subscription_buttons: std::cell::Cell::new((0.0, 0.0)),
            players_list: players_list::PlayersList::default(),
            players_parent: None,
            backup_row_buttons: std::cell::RefCell::new(Vec::new()),
            settings_scroll: crate::ui::Scroll::default(),
            settings_slider: None,
            other_slider: None,
            after_save: None,
            configure_changed: false,
            pending_saves: Vec::new(),
            redirect_to_pdp: false,
            template_link_rect: std::cell::Cell::new([0.0; 4]),
            trial: false,
            trial_job: None,
            live_players: std::collections::HashMap::new(),
            live_job: None,
            last_list_refresh: Instant::now(),
            last_pending_refresh: Instant::now(),
            last_news_refresh: Instant::now(),
            region_screen_requested: false,
            template_images: std::cell::RefCell::new(std::collections::HashMap::new()),
            world_icons: std::cell::RefCell::new(std::collections::HashMap::new()),
            skin_workers: SkinWorkers {
                profiles: std::sync::Arc::new(std::sync::Mutex::new(crate::skins::Resolver::new())),
                downloads: std::sync::Arc::new(std::sync::Mutex::new(
                    crate::skins::Downloader::new(skin_root),
                )),
            },
            skin_faces: std::cell::RefCell::new(std::collections::HashMap::new()),
        };
        // `RealmsNewsManager`'s constructor: the stored link and read state start the
        // session (`RealmsPersistence.readFile` of the game directory's file).
        let (stored_link, stored_unread) = screen.read_news_persistence();
        screen.news_link = stored_link;
        screen.news_unread = stored_unread;
        screen.refresh();
        screen
    }

    /// `new RealmsMainScreen(lastScreen, ...)` from the title screen: vanilla sets
    /// `redirectToPdpIfNoRealms`, so a first empty list opens the product page.
    pub fn from_title(saves: Option<PathBuf>) -> Self {
        let mut screen = Self::with_saves(saves);
        screen.redirect_to_pdp = true;
        screen
    }

    /// `RealmsPersistence.getPathToData`: `realms_persistence.json` in the game
    /// directory — the saves folder's parent.
    fn news_persistence_path(&self) -> Option<PathBuf> {
        self.saves
            .as_ref()?
            .parent()
            .map(|dir| dir.join("realms_persistence.json"))
    }

    /// `RealmsPersistence.readFile`: the stored news link and its read flag; a missing
    /// or unreadable file is the fresh state.
    fn read_news_persistence(&self) -> (Option<String>, bool) {
        let Some(path) = self.news_persistence_path() else {
            return (None, false);
        };
        match std::fs::read_to_string(&path) {
            Ok(json) => {
                let data: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
                (
                    data["newsLink"].as_str().map(str::to_owned),
                    data["hasUnreadNews"].as_bool().unwrap_or(false),
                )
            }
            Err(_) => (None, false),
        }
    }

    /// `RealmsPersistence.writeFile`.
    pub(super) fn write_news_persistence(&self, link: Option<&str>, unread: bool) {
        let Some(path) = self.news_persistence_path() else {
            return;
        };
        let json = serde_json::json!({ "newsLink": link, "hasUnreadNews": unread });
        let _ = std::fs::write(&path, json.to_string());
    }

    pub fn layout_state(&self) -> LayoutState {
        match &self.state {
            FetchState::Loading(_) => LayoutState::Loading,
            // A notification entry alone makes the list (`RealmsMainScreen`'s `LIST`).
            FetchState::Loaded(servers)
                if !servers.is_empty() || !self.notifications.is_empty() =>
            {
                LayoutState::List
            }
            _ => LayoutState::NoRealms,
        }
    }

    /// `AbstractSelectionList.updateNarration` over the selected server
    /// (`ServerEntry.getNarration`): the list narrates its selection as a widget line.
    pub fn narration(&self) -> Option<String> {
        if !matches!(self.subscreen, SubScreen::Main) {
            return None;
        }
        let server = self.selected_server()?;
        if server.state == "UNINITIALIZED" {
            return Some(crate::screen_narrator::translate(
                "gui.narrate.button",
                &[&crate::lang::get("mco.selectServer.uninitialized")],
            ));
        }
        Some(crate::screen_narrator::translate(
            "narrator.select",
            &[&server.name],
        ))
    }

    /// `RealmsUtil.extractPlayerFace`: a player's head in a `horizon/world-iconN` slot,
    /// resolved and downloaded on the title screen's own workers. `None` until both
    /// answers are there (or when the player has no profile or skin).
    pub(super) fn face_sprite(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        uuid: Option<&str>,
        slot: usize,
    ) -> Option<String> {
        let id = uuid.and_then(horizon_client_render::auth::parse_uuid)?;
        let (value, signature) = {
            let mut profiles = self.skin_workers.profiles.lock().ok()?;
            let crate::skins::Resolve::Done(Some(profile)) =
                profiles.state_for_game(&crate::skins::NameOrId::Id(id))
            else {
                return None;
            };
            profile.textures(crate::skins::profile_property_keys())?
        };
        let textures = crate::skins::unpack(&value, signature, crate::skins::texture_uris());
        let url = textures.skin?;
        let location = crate::skins::skin_location(&crate::skins::texture_hash(&url)?);
        let mut downloads = self.skin_workers.downloads.lock().ok()?;
        if downloads.state(crate::skins::Kind::Skin, &url) != crate::skins::Download::Ready {
            return None;
        }
        // The ready list is the game's hand-off; drain it so it does not grow, then
        // read the processed 64x64 skin from the downloader's own cache.
        let _ = downloads.take_ready();
        let cached = self.skin_faces.borrow().get(&location).cloned();
        let face = match cached {
            Some(face) => face,
            None => {
                let skin = downloads.image(&location)?;
                let face = face_from_skin(skin)?;
                self.skin_faces
                    .borrow_mut()
                    .insert(location.clone(), face.clone());
                face
            }
        };
        drop(downloads);
        icon_sprite(batch, atlas, slot, &face)
    }

    /// `RealmsMainScreen.createAddRealmButton`: with a trial available the button reads
    /// "free trial" instead of "buy".
    pub(super) fn add_realm_label(&self) -> String {
        if self.trial {
            crate::lang::get("mco.selectServer.freeTrial")
        } else {
            crate::lang::get("mco.selectServer.purchase")
        }
    }

    pub(super) fn servers(&self) -> &[RealmServer] {
        match &self.state {
            FetchState::Loaded(servers) => servers,
            _ => &[],
        }
    }

    pub(super) fn selected_server(&self) -> Option<&RealmServer> {
        self.servers().get(self.selected?)
    }

    /// `NotificationMessageEntry`'s notification: the first `visitUrl` one, as
    /// `refreshEntries` adds an entry for it and stops.
    pub(super) fn notice(&self) -> Option<&RealmsNotification> {
        self.notifications
            .iter()
            .find(|notification| notification.kind == "visitUrl" && notification.url.is_some())
    }

    /// `NotificationMessageEntry.textWidth`: the row is 300 wide, 40 a side.
    pub(super) fn notice_lines(&self, atlas: &HudAtlas) -> Vec<String> {
        match self.notice() {
            Some(notification) => {
                wrap_lines(&notification.visit_message(), atlas, ROW_WIDTH - 80.0)
            }
            None => Vec::new(),
        }
    }

    /// `RealmsMainScreen.markNotificationsAsSeen`: the list's entry is answered as seen
    /// once (`handledSeenNotifications` holds the ones already sent).
    pub(super) fn mark_notifications_seen(&mut self) {
        let Some(uuid) = self
            .notice()
            .filter(|notification| {
                !notification.seen && !self.handled_seen.contains(&notification.uuid)
            })
            .map(|notification| notification.uuid.clone())
        else {
            return;
        };
        self.handled_seen.push(uuid.clone());
        if let Some(client) = client() {
            spawn(move || client.notifications_seen(std::slice::from_ref(&uuid)));
        }
    }

    /// `RealmsMainScreen.dismissNotification`: the service is told and the entry leaves.
    pub(super) fn dismiss_notification(&mut self, uuid: &str) {
        let Some(notification) = self.notifications.iter().find(|n| n.uuid == uuid) else {
            return;
        };
        if !notification.dismissable {
            return;
        }
        let uuid = notification.uuid.clone();
        self.notifications.retain(|n| n.uuid != uuid);
        if let Some(client) = client() {
            let uuids = vec![uuid];
            self.dismiss_job = Some(spawn(move || client.notifications_dismiss(&uuids)));
        }
    }

    /// `RealmsHeader.NotificationButton.extractNotificationCounter`: the badge sits 8x8
    /// at the button's top right corner (x + width - 5, y - 3) — drawn on top of the
    /// button, so [`Self::draw`] cannot have drawn it: the buttons render after. Unread
    /// news shows notification/more; the invite button counts the service's pending
    /// invites, notification/1..5 then more. The main screen only (`draw_main`'s header).
    pub fn draw_header_badges(&self, atlas: &HudAtlas, batch: &mut HudBatch, w: f32) {
        // `RealmsHeader` belongs to the main list and the product page alike: both draw
        // the pending-invite and news badges on their buttons.
        if !matches!(self.subscreen, SubScreen::Main | SubScreen::AddRealm { .. }) {
            return;
        }
        let cx = (w / 2.0).floor();
        let badge = |count: u32| match count {
            0 => None,
            1 => Some("gui/sprites/notification/1"),
            2 => Some("gui/sprites/notification/2"),
            3 => Some("gui/sprites/notification/3"),
            4 => Some("gui/sprites/notification/4"),
            5 => Some("gui/sprites/notification/5"),
            _ => Some("gui/sprites/notification/more"),
        };
        if self.news_unread
            && let Some(sprite) = badge(u32::MAX)
            && atlas.sprites.contains_key(sprite)
        {
            crate::ui::blit_sprite(
                batch,
                atlas,
                sprite,
                cx + 154.0 - 20.0 + 15.0,
                12.0 - 3.0,
                8.0,
                8.0,
                u32::MAX,
            );
        }
        if self.pending_invites > 0
            && let Some(sprite) = badge(self.pending_invites)
            && atlas.sprites.contains_key(sprite)
        {
            crate::ui::blit_sprite(
                batch,
                atlas,
                sprite,
                cx + 154.0 - 44.0 + 15.0,
                12.0 - 3.0,
                8.0,
                8.0,
                u32::MAX,
            );
        }
    }

    /// `RealmsMainScreen.refreshServerList`.
    pub fn refresh(&mut self) {
        self.selected = None;
        let now = Instant::now();
        self.last_list_refresh = now;
        self.last_pending_refresh = now;
        self.last_news_refresh = now;
        self.news_job = client().map(|client| spawn(move || client.news_link()));
        self.notifications_job = client().map(|client| spawn(move || client.notifications()));
        // `RealmsHeader`'s invite badge counts the service's pending invites
        // (`numberOfPendingInvites`).
        self.pending_invites_job = client().map(|client| spawn(move || client.pending_invites()));
        // `RealmsDataFetcher.trialAvailabilityTask`: the footer's free-trial button.
        self.trial_job = client().map(|client| spawn(move || client.trial_available()));
        // `RealmsDataFetcher.liveStatsTask`: the rows' online faces.
        self.live_job = client().map(|client| spawn(move || client.live_players()));
        self.state = match client() {
            Some(client) => FetchState::Loading(spawn(move || client.list_worlds())),
            None => FetchState::Unauthenticated,
        };
    }

    /// `RealmsGenericErrorScreen.onClose`: the `nextScreen` returns; a bare configure
    /// screen starts its fetches again (`RealmsConfigureWorldScreen.init`).
    pub(super) fn restore_after_error(&mut self, next: SubScreen) {
        self.subscreen = next;
        if matches!(
            self.subscreen,
            SubScreen::Configure {
                subscription: None,
                detail: None,
                ..
            }
        ) {
            self.start_configure_subscription();
            self.start_configure_detail();
        }
        // The download task's error returns to the backup list, which reads again.
        if matches!(self.subscreen, SubScreen::Backups { backups: None, .. }) {
            self.start_backups();
        }
    }

    /// `LongRunningTask.error`: a task's failure replaces the screen with
    /// `RealmsGenericErrorScreen(new Component(message), nextScreen)` — the generic title
    /// and the message as its detail; OK returns to the list.
    pub(super) fn show_generic_error(&mut self, detail: String) {
        self.subscreen = SubScreen::Error {
            title: crate::lang::get("mco.errorMessage.generic"),
            detail,
            next: Box::new(SubScreen::Main),
        };
    }

    /// `RealmsMainScreen.openRealmsPdp`: the product page, and its `trialAvailable` check.
    pub(super) fn open_pdp(&mut self) {
        let trial_job = client().map(|client| spawn(move || client.trial_available()));
        self.subscreen = SubScreen::AddRealm {
            scroll: crate::ui::Scroll::default(),
            content: std::cell::Cell::new(0.0),
            rows: std::cell::RefCell::new(Vec::new()),
            trial: false,
            trial_job,
        };
    }
}
