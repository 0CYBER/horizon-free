use super::*;

impl Screen {
    /// Play: `RealmsMainScreen.play` → `GetServerDetailsTask` on a worker. The screen
    /// shows "Connecting to the Realm..." and stays responsive.
    pub(super) fn play_selected(&mut self) -> Outcome {
        match self.selected_server() {
            Some(server) => self.start_join(server.clone()),
            None => Outcome::None,
        }
    }

    /// `RealmsMainScreen.play` for `server`, the list's or the configuration screen's.
    pub(super) fn start_join(&mut self, server: RealmServer) -> Outcome {
        if !server.is_open() {
            return Outcome::None;
        }
        // `RealmsMainScreen.play(server, cancelScreen)`: the screen that asked is the
        // one `RealmsTermsScreen` returns to.
        let last = Box::new(self.subscreen.clone());
        self.start_join_from(server, last)
    }

    /// `GetServerDetailsTask` from `last`, the screen its failures and the terms screen
    /// return to.
    pub(super) fn start_join_from(&mut self, server: RealmServer, last: Box<SubScreen>) -> Outcome {
        let Some(client) = client() else {
            return Outcome::None;
        };
        let aborted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&aborted);
        let id = server.id;
        let job = spawn(move || fetch_address(&client, id, &flag));
        self.joining = Some((job, aborted));
        self.subscreen = SubScreen::Connecting {
            server,
            error: None,
            last,
        };
        Outcome::None
    }

    /// `RealmsConfigureWorldScreen.init`'s `fetchSubscription`: the subscription tab's
    /// data, on a worker.
    pub(super) fn start_configure_subscription(&mut self) {
        let SubScreen::Configure {
            server,
            subscription_job,
            ..
        } = &mut self.subscreen
        else {
            return;
        };
        if subscription_job.is_some() {
            return;
        }
        if let Some(client) = client() {
            let id = server.id;
            *subscription_job = Some(spawn(move || client.subscription_for(id)));
        }
    }

    /// `RealmsConfigureWorldScreen.init`'s `fetchServerData`: the slots and players, on a
    /// worker.
    pub(super) fn start_configure_detail(&mut self) {
        let SubScreen::Configure {
            server, detail_job, ..
        } = &mut self.subscreen
        else {
            return;
        };
        if detail_job.is_some() {
            return;
        }
        if let Some(client) = client() {
            let id = server.id;
            *detail_job = Some(spawn(move || client.get_own_realm(id)));
        }
        self.start_configure_tier();
        self.start_configure_regions();
    }

    /// `RealmsConfigureWorldScreen.init`'s `fetchTierConfiguration`: asked again on every
    /// entry until it answered (`tierConfigurationFetched`).
    fn start_configure_tier(&mut self) {
        let SubScreen::Configure {
            server,
            tier,
            tier_job,
            ..
        } = &mut self.subscreen
        else {
            return;
        };
        if tier.is_some() || tier_job.is_some() {
            return;
        }
        if let Some(client) = client() {
            let id = server.id;
            *tier_job = Some(spawn(move || client.get_tier_configuration(id)));
        }
    }

    /// `RealmsConfigureWorldScreen.init`'s `fetchRegionData`: the settings tab's region
    /// list, fetched on entry (not only when its button is pressed).
    pub(super) fn start_configure_regions(&mut self) {
        let SubScreen::Configure {
            regions,
            regions_job,
            ..
        } = &mut self.subscreen
        else {
            return;
        };
        if regions.is_some() || regions_job.is_some() {
            return;
        }
        if let Some(client) = client() {
            *regions_job = Some(spawn(move || client.preferred_regions()));
        }
    }

    /// `RealmsInviteScreen.onInvite`: a blank name or one already invited is refused
    /// before any request; the rest goes to `RealmsClient.invite` on a worker.
    pub(super) fn invite_clicked(&mut self) {
        let (name, id, already) = match &self.subscreen {
            SubScreen::Invite {
                server,
                players,
                name,
                job,
                ..
            } if job.is_none() => (
                name.clone(),
                server.id,
                // `RealmsInviteScreen.onInvite`: the duplicate check reads
                // the field whole (`equalsIgnoreCase(profileName)`); only
                // the invite itself takes the trimmed name.
                players
                    .iter()
                    .any(|p| Self::equals_ignore_case(&p.name, name)),
            ),
            _ => return,
        };
        let refusal = if is_blank(&name) {
            Some("mco.configure.world.players.error")
        } else if already {
            Some("mco.configure.world.players.invite.duplicate")
        } else {
            None
        };
        if let SubScreen::Invite { job, error, .. } = &mut self.subscreen {
            if let Some(key) = refusal {
                *error = Some(crate::lang::get(key));
                return;
            }
            if let Some(client) = client() {
                *error = None;
                *job = Some(spawn(move || {
                    client.invite_player(id, name.trim_matches(|c| c <= ' '))
                }));
            }
        }
    }

    /// A chosen region preference: back to the settings tab with it.
    pub(super) fn back_to_settings(
        &mut self,
        server: RealmServer,
        settings: SettingsDraft,
        detail: Option<Result<RealmServer, RealmsError>>,
        tier: Option<Result<RealmTierConfiguration, RealmsError>>,
    ) {
        self.subscreen = SubScreen::Configure {
            server,
            tab: ConfigureTab::Settings,
            subscription: None,
            subscription_job: None,
            detail,
            detail_job: None,
            deleting: None,
            switching_slot: None,
            member_job: None,
            tier,
            tier_job: None,
            settings: Some(settings),
            players_scroll: crate::ui::Scroll::default(),
            regions: None,
            regions_job: None,
            saving: None,
            error: None,
            job: None,
        };
        self.start_configure_subscription();
        self.start_configure_detail();
    }

    /// `RealmsConfigureWorldScreen.saveSettings`: `StringUtil.isBlank(desc)
    /// ? "" : desc` — a whitespace-only description saves empty, any other
    /// keeps its spaces.
    pub(super) fn saved_description(description: &str) -> String {
        if horizon_core::java_character::is_blank(description) {
            String::new()
        } else {
            description.to_owned()
        }
    }

    /// Java `String.equalsIgnoreCase`: same length, and each pair of chars
    /// equal or equal under simple upper- or lowercase mapping (so `ſ`
    /// matches `s` and the Kelvin sign matches `k`, where an ASCII-only
    /// compare would miss them).
    pub(super) fn equals_ignore_case(a: &str, b: &str) -> bool {
        a.chars().count() == b.chars().count()
            && a.chars().zip(b.chars()).all(|(x, y)| {
                x == y
                    || x.to_uppercase().eq(y.to_uppercase())
                    || x.to_lowercase().eq(y.to_lowercase())
            })
    }

    /// `RealmsSettingsTab.onDeselected` → `RealmsConfigureWorldScreen.saveSettings`: the name,
    /// description and region preference through `RealmsClient.updateConfiguration`, and a
    /// changed distance through its own PUT — each only when it differs from what the service
    /// has.
    /// Whether a save request went out: the buttons that must wait for it
    /// (`Play`, the open/close toggle) continue immediately when nothing changed.
    pub(super) fn save_settings_tab(&mut self) -> bool {
        let SubScreen::Configure {
            tab: ConfigureTab::Settings,
            server,
            detail,
            settings: Some(draft),
            tier,
            saving,
            ..
        } = &mut self.subscreen
        else {
            return false;
        };
        if saving.is_some() {
            return false;
        }
        let wanted = draft.preference_dto();
        let region_changed = server.region_selection_preference.as_ref().map_or(
            wanted.region_selection_preference != client::AUTOMATIC_OWNER,
            |p| *p != wanted,
        );
        let configuration_changed = draft.name.trim() != server.name
            || Self::saved_description(&draft.description) != server.motd
            || region_changed;
        let (render_distance, sim_distance) = match tier.as_ref() {
            Some(Ok(config)) => (
                changed_distance(draft.render_distance, config.render_distance.as_ref()),
                changed_distance(draft.simulation_distance, config.sim_distance.as_ref()),
            ),
            _ => (None, None),
        };
        if !configuration_changed && render_distance.is_none() && sim_distance.is_none() {
            return false;
        }
        let Some(Ok(detail)) = detail else {
            return false;
        };
        let Some(slot) = detail.slots.get(&detail.active_slot).cloned() else {
            return false;
        };
        let Some(client) = client() else {
            return false;
        };
        let (id, name, description) = (
            server.id,
            draft.name.trim().to_owned(),
            Self::saved_description(&draft.description),
        );
        *saving = Some(spawn(move || {
            if configuration_changed {
                client.update_configuration(id, &name, &description, &wanted, &slot)?;
            }
            if let Some(render_distance) = render_distance {
                client.update_render_distance(id, render_distance)?;
            }
            if let Some(simulation_distance) = sim_distance {
                client.update_simulation_distance(id, simulation_distance)?;
            }
            Ok(())
        }));
        true
    }

    /// `RealmsSettingsTab.save`'s callers: run `action` after the save request, or at once
    /// when there is nothing to save.
    pub(super) fn save_then(&mut self, action: AfterSave) -> Outcome {
        if self.save_settings_tab() {
            self.after_save = Some(action);
            Outcome::None
        } else {
            self.run_after_save(action)
        }
    }

    /// The action a completed save unlocks (`RealmsConfigureWorldScreen.closeTheWorld`,
    /// `openTheWorld` and Play).
    pub(super) fn run_after_save(&mut self, action: AfterSave) -> Outcome {
        match action {
            AfterSave::Play(server) => self.start_join(server),
            AfterSave::Close(id) => {
                if let SubScreen::Configure { error, job, .. } = &mut self.subscreen
                    && job.is_none()
                    && let Some(client) = client()
                {
                    *error = None;
                    *job = Some(spawn(move || client.close_realm(id)));
                }
                Outcome::None
            }
            AfterSave::Open(id) => {
                if let SubScreen::Configure { error, job, .. } = &mut self.subscreen
                    && job.is_none()
                    && let Some(client) = client()
                {
                    *error = None;
                    *job = Some(spawn(move || client.open_realm(id)));
                }
                Outcome::None
            }
        }
    }

    /// `RealmsSettingsTab.openPreferenceSelector`, once the region list is there.
    pub(super) fn open_region_preference(&mut self) {
        let SubScreen::Configure {
            server,
            settings: Some(draft),
            regions: Some(Ok(list)),
            detail,
            tier,
            ..
        } = &self.subscreen
        else {
            return;
        };
        let (server, settings, regions) = (server.clone(), draft.clone(), list.clone());
        let selected = Some((settings.preference, settings.region.clone()));
        self.subscreen = SubScreen::RegionPreference {
            server,
            settings,
            regions,
            selected,
            scroll: crate::ui::Scroll::default(),
            detail: detail.clone(),
            tier: tier.clone(),
        };
    }

    /// `RealmsSlotOptionsScreen.onClose`: back to the worlds tab.
    pub(super) fn back_to_worlds(&mut self) {
        let SubScreen::SlotOptions { server, .. } = &self.subscreen else {
            return;
        };
        let server = server.clone();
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

    /// `RealmsSlotOptionsScreen.saveSettings`: the edited slot, saved on a worker. A world
    /// that is not NORMAL keeps its stored spawn protection and force-game-mode, as
    /// vanilla does.
    pub(super) fn save_slot_options(&mut self) {
        let SubScreen::SlotOptions {
            server,
            slot,
            name,
            difficulty,
            game_mode,
            force_game_mode,
            spawn_protection,
            job,
            ..
        } = &mut self.subscreen
        else {
            return;
        };
        if job.is_some() {
            return;
        }
        // `saveSettings`: ADVENTUREMAP, EXPERIENCE and INSPIRATION keep the slot's own
        // spawn protection and force toggle (the screen built theirs as 0 and false for
        // everything else, MINIGAME included); the name saves verbatim — the default
        // name stores as empty (`setWorldName`), no trim.
        let keeps_own = matches!(
            server.world_type.as_str(),
            "ADVENTUREMAP" | "EXPERIENCE" | "INSPIRATION"
        );
        let default_name = crate::lang::tr(
            "mco.configure.world.slot",
            &[&slot.slot_id as &dyn std::fmt::Display],
        );
        let slot_name = if name == &default_name {
            String::new()
        } else {
            name.clone()
        };
        let updated = RealmSlot {
            slot_id: slot.slot_id,
            options: RealmWorldOptions {
                spawn_protection: if keeps_own {
                    slot.options.spawn_protection
                } else {
                    *spawn_protection
                },
                force_game_mode: if keeps_own {
                    slot.options.force_game_mode
                } else {
                    *force_game_mode
                },
                difficulty: *difficulty as i32,
                game_mode: *game_mode as i32,
                slot_name,
                version: slot.options.version.clone(),
                compatibility: slot.options.compatibility.clone(),
                template_id: slot.options.template_id,
                template_image: slot.options.template_image.clone(),
                empty: slot.options.empty,
            },
            settings: slot.settings.clone(),
        };
        if let Some(client) = client() {
            let id = server.id;
            *job = Some(spawn(move || client.update_slot(id, &updated)));
        }
    }

    /// `RealmsInviteCodesScreen.refreshInviteCodes`: the list reads again.
    pub(super) fn start_invite_codes(&mut self) {
        let SubScreen::InviteCodes {
            server,
            list_job,
            selected,
            ..
        } = &mut self.subscreen
        else {
            return;
        };
        if list_job.is_some() {
            return;
        }
        // `refreshInviteCodes` clears the selection before the list reads again.
        *selected = None;
        if let Some(client) = client() {
            let id = server.id;
            *list_job = Some(spawn_request(move || client.invite_codes(id)));
        }
    }

    /// `RealmsEditInviteCodeScreen`'s save or delete done: back to the codes list, which
    /// reads again.
    pub(super) fn back_to_codes(&mut self) {
        let SubScreen::EditCode { server, .. } = &self.subscreen else {
            return;
        };
        let server = server.clone();
        self.subscreen = SubScreen::InviteCodes {
            server,
            codes: None,
            list_job: None,
            job: None,
            error: None,
            selected: None,
        };
        self.start_invite_codes();
    }

    pub(super) fn players_ready(&self) -> bool {
        matches!(
            self.subscreen,
            SubScreen::Configure {
                tab: ConfigureTab::Players,
                detail: Some(Ok(_)),
                subscription: Some(Ok(_)),
                regions: Some(Ok(_)),
                tier: Some(Ok(_)),
                ..
            }
        )
    }

    pub(crate) fn click_player_action(&mut self, action: PlayerAction) -> Outcome {
        if !self.players_ready() {
            return Outcome::None;
        }
        let SubScreen::Configure {
            server,
            detail: Some(Ok(detail)),
            switching_slot,
            member_job,
            ..
        } = &mut self.subscreen
        else {
            return Outcome::None;
        };
        if member_job.is_some() || switching_slot.is_some() {
            return Outcome::None;
        }
        let id = match action {
            PlayerAction::Op(id) | PlayerAction::Deop(id) | PlayerAction::Remove(id) => id,
        };
        if id == 0 {
            return Outcome::None;
        }
        let Some(player) = detail.players.iter().find(|p| player_uuid(p) == Some(id)) else {
            return Outcome::None;
        };
        match action {
            PlayerAction::Remove(_) => {
                let player = player.clone();
                let parent = Box::new(std::mem::replace(&mut self.subscreen, SubScreen::Main));
                self.subscreen = SubScreen::Popup(Popup::Uninvite { player, parent });
            }
            PlayerAction::Op(_) | PlayerAction::Deop(_) => {
                let op = matches!(action, PlayerAction::Op(_));
                if player.operator != op
                    && let Some(client) = client()
                {
                    let realm = server.id;
                    let uuid = format!("{id:032x}");
                    *member_job = Some(spawn(move || {
                        if op {
                            client.op_player(realm, &uuid)
                        } else {
                            client.deop_player(realm, &uuid)
                        }
                    }));
                }
            }
        }
        Outcome::None
    }

    pub(super) fn confirm_player_removal(
        &mut self,
        player: &PlayerInfo,
        parent: SubScreen,
        uninvite: impl FnOnce(i64, u128),
    ) {
        self.subscreen = parent;
        if let Some(uuid) = player_uuid(player)
            && let SubScreen::Configure {
                server,
                detail: Some(Ok(detail)),
                ..
            } = &mut self.subscreen
        {
            server.players.retain(|p| player_uuid(p) != Some(uuid));
            detail.players.retain(|p| player_uuid(p) != Some(uuid));
            uninvite(server.id, uuid);
        }
    }

    pub(super) fn back_to_players_tab(&mut self) {
        let server = match &self.subscreen {
            SubScreen::Invite { server, .. }
            | SubScreen::InviteCodes { server, .. }
            | SubScreen::EditCode { server, .. } => server.clone(),
            _ => return,
        };
        if let Some(parent) = self.players_parent.take() {
            self.subscreen = *parent;
        } else {
            self.restore_after_error(configure_screen(server, ConfigureTab::Players));
        }
    }

    /// `RealmsInviteScreen.onClose`: back to the configuration page that opened it.
    pub(super) fn back_to_players(&mut self) {
        if matches!(self.subscreen, SubScreen::Invite { .. }) {
            self.back_to_players_tab();
        }
    }
}
