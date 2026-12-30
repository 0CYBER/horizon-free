use super::*;

impl Screen {
    pub(super) fn draw_main(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cursor: (f32, f32),
        w: f32,
        h: f32,
        list_focused: bool,
    ) {
        let cx = (w / 2.0).floor();
        let mid = (h / 2.0).floor();
        let t = crate::lang::get;
        // RealmsHeader: the Realms logo, and the join button's width (`text + 16`, at
        // most half of the 308 content the 128-wide logo leaves).
        if atlas.sprites.contains_key("gui/title/realms") {
            realms_logo(batch, atlas, cx, 5.0);
        } else {
            centered(batch, atlas, &t("mco.title"), cx, 12.0, u32::MAX);
        }
        let join = t("mco.selectServer.joinRealm");
        self.join_width
            .set((HudBatch::text_width(atlas, &join) + 16.0).min(90.0));
        let footer_h = main_footer_h(self.layout_state());
        let (top, bottom) = (HEADER_HEIGHT, h - footer_h);
        // Only the LIST layout has an `ObjectSelectionList`: LOADING and NO_REALMS put a
        // `LoadingDotsWidget` or the empty-state content straight into the contents frame,
        // so no list band or separators.
        if self.layout_state() == LayoutState::List {
            draw_list_panel(batch, atlas, w, top, bottom);
        }
        let rx = ((w - ROW_WIDTH) / 2.0).floor();
        let paragraph = |batch: &mut HudBatch, text: &str, color: u32| {
            for (i, line) in wrap_lines(text, atlas, CONTENT_WIDTH).iter().enumerate() {
                centered(batch, atlas, line, cx, mid - 10.0 + i as f32 * 10.0, color);
            }
        };

        match &self.state {
            FetchState::Unauthenticated => {
                paragraph(batch, &t("horizon.realms.not_signed_in"), GREY)
            }
            FetchState::Loading(_) => {
                // `layout.addToContents(new LoadingDotsWidget(...))`: the widget is 28 tall
                // (2 + 9 + 6 + 9 + 2) and sits at the contents' top — `header + 30`, or the
                // space above the footer when the window is shorter. The message is white
                // at +2, the dots grey (-8355712) at +17.
                let y = 74.0_f32.min(h - footer_h - 28.0);
                centered(
                    batch,
                    atlas,
                    &t("mco.selectServer.loading"),
                    cx,
                    y + 2.0,
                    u32::MAX,
                );
                centered(batch, atlas, loading_dots(), cx, y + 17.0, 0xFF80_8080);
            }
            FetchState::Error(e) => paragraph(batch, &e.text(), RED),
            FetchState::Loaded(servers) if servers.is_empty() && self.notice().is_some() => {
                self.draw_notice(batch, atlas, cursor, rx, top, bottom);
            }
            FetchState::Loaded(servers) if servers.is_empty() => {
                self.notice_height.set(0.0);
                // `createNoRealmsContent`: the 130x64 image, 8 of spacing, then a
                // `FocusableTextWidget` padded 4 and wrapping at 308 - 8 = 300. The
                // column sits at the contents' top (74), or above the footer when short.
                let lines = wrap_lines(&t("mco.selectServer.noRealms"), atlas, 300.0);
                let content_h = 64.0 + 8.0 + lines.len() as f32 * 9.0 + 8.0;
                let img_y = 74.0_f32.min(h - footer_h - content_h);
                if atlas.sprites.contains_key("gui/realms/no_realms") {
                    batch.sprite_scaled(
                        atlas,
                        "gui/realms/no_realms",
                        cx - 65.0,
                        img_y,
                        130.0,
                        64.0,
                        u32::MAX,
                    );
                }
                for (i, line) in lines.iter().enumerate() {
                    centered(
                        batch,
                        atlas,
                        line,
                        cx,
                        img_y + 64.0 + 8.0 + 4.0 + i as f32 * 9.0,
                        u32::MAX,
                    );
                }
            }
            FetchState::Loaded(servers) => {
                // `NotificationMessageEntry` sits above the servers; the list scrolls
                // (`ObjectSelectionList`), so both move with the scroll and the rows
                // cull at the edges instead of stopping the list.
                let amount = self.main_scroll.amount;
                let notice = self.draw_notice(batch, atlas, cursor, rx, top - amount, bottom);
                let content = notice + servers.len() as f32 * ROW_HEIGHT;
                // `AbstractSelectionList` scissorses its entries (a half-visible row must
                // not paint over the header or the footer); the scrollbar draws outside.
                let first = batch.vertices.len();
                let mut face_slot = 0usize;
                for (i, server) in servers.iter().enumerate() {
                    let y = top + 2.0 + notice + i as f32 * ROW_HEIGHT - amount;
                    if y + ROW_HEIGHT <= top || y >= bottom {
                        continue;
                    }
                    if self.selected == Some(i) {
                        // `AbstractSelectionList.extractSelection`: the entry's own
                        // 300x36 rectangle in white with the list focused, grey without,
                        // then its black inner fill.
                        batch.fill(
                            atlas,
                            rx,
                            y,
                            ROW_WIDTH,
                            ROW_HEIGHT,
                            if list_focused {
                                0xFFFF_FFFF
                            } else {
                                0xFF80_8080
                            },
                        );
                        batch.fill(
                            atlas,
                            rx + 1.0,
                            y + 1.0,
                            ROW_WIDTH - 2.0,
                            ROW_HEIGHT - 2.0,
                            rgba(0, 0, 0, 255),
                        );
                    }
                    if server.state == "UNINITIALIZED" {
                        // `ServerEntry.extractContent`: `getContentX() - 5` is the globe
                        // (contentX is the row's +2), `getContentX() + 40 - 2` the green
                        // "click to start" line instead of the name and owner.
                        crate::ui::blit_sprite(
                            batch,
                            atlas,
                            "gui/sprites/icon/new_realm",
                            rx + 2.0 - 5.0,
                            y + ROW_HEIGHT / 2.0 - 10.0,
                            40.0,
                            20.0,
                            u32::MAX,
                        );
                        batch.text(
                            atlas,
                            &t("mco.selectServer.uninitialized"),
                            rx + 40.0,
                            y + ROW_HEIGHT / 2.0 - 4.0,
                            rgba(127, 255, 127, 255),
                            true,
                        );
                        continue;
                    }
                    // `ServerEntry.extractContent`: the owner's 32px face at the content
                    // origin (`extractPlayerFace`), the lines at +1/+12/+23 of it, the
                    // text 2 right of the face's 36.
                    let face =
                        self.face_sprite(batch, atlas, server.owner_uuid.as_deref(), face_slot);
                    face_slot += 1;
                    batch.sprite_scaled(
                        atlas,
                        face.as_deref().unwrap_or("misc/unknown_server"),
                        rx + 2.0,
                        y + 2.0,
                        32.0,
                        32.0,
                        u32::MAX,
                    );
                    let text_x = rx + 38.0;
                    let first_y = y + 1.0;
                    let minigame_active = server.world_type == "MINIGAME";
                    // `extractFirstLine`: the version right-aligned 20 in from the edge,
                    // grey; the name clamps before it (`extractClampedString`).
                    let version = if minigame_active || server.active_version.is_empty() {
                        None
                    } else {
                        Some(server.active_version.clone())
                    };
                    let version_x = version.as_ref().map(|version| {
                        rx + ROW_WIDTH - HudBatch::text_width(atlas, version) - 20.0
                    });
                    let name_max = version_x.unwrap_or(rx + ROW_WIDTH - 38.0 - 20.0);
                    let name = clamp_text(atlas, &server.name, name_max - text_x);
                    batch.text(atlas, &name, text_x, first_y, u32::MAX, true);
                    if let Some(version) = &version {
                        batch.text(
                            atlas,
                            version,
                            version_x.expect("a version x"),
                            first_y,
                            GREY,
                            true,
                        );
                    }
                    // `extractSecondLine`: a minigame Realm names it — the key's text in
                    // -171 and the name grey — any other world shows its game mode
                    // right-aligned (hardcore in red with its heart) with the description
                    // clamping before it.
                    let second_y = y + 12.0;
                    if minigame_active {
                        let template = t("mco.selectServer.minigameName");
                        let prefix = template.strip_suffix("%s").unwrap_or(&template);
                        // The whole line carries -171 (#FFFF55); the name's grey style
                        // takes over for its span.
                        batch.text(atlas, prefix, text_x, second_y, 0xFF55_FFFF, true);
                        if let Some(minigame) =
                            server.minigame_name.as_deref().filter(|m| !m.is_empty())
                        {
                            let px = text_x + HudBatch::text_width(atlas, prefix);
                            batch.text(atlas, minigame, px, second_y, GREY, true);
                        }
                    } else {
                        let game_mode = if server.game_mode == 0 {
                            Some(t("selectWorld.gameMode.survival"))
                        } else if server.game_mode == 1 {
                            Some(t("selectWorld.gameMode.creative"))
                        } else if server.game_mode == 2 {
                            Some(t("selectWorld.gameMode.adventure"))
                        } else {
                            None
                        };
                        let mode = match game_mode.as_deref() {
                            // `getGameModeComponent`: hardcore's own name in -65536 with
                            // the heart 10 left of it; the others grey.
                            Some(_) if server.is_hardcore => {
                                Some((t("gameMode.hardcore"), 0xFF00_00FF))
                            }
                            Some(mode) => Some((mode.to_owned(), GREY)),
                            None => None,
                        };
                        let mode_x = mode.as_ref().map(|(mode, _)| {
                            rx + ROW_WIDTH - HudBatch::text_width(atlas, mode) - 20.0
                        });
                        if let (Some((mode, color)), Some(mode_x)) = (&mode, mode_x) {
                            batch.text(atlas, mode, mode_x, second_y, *color, true);
                        }
                        if server.is_hardcore
                            && let Some(mode_x) = mode_x
                            && atlas
                                .sprites
                                .contains_key("gui/sprites/hud/heart/hardcore_full")
                        {
                            crate::ui::blit_sprite(
                                batch,
                                atlas,
                                "gui/sprites/hud/heart/hardcore_full",
                                mode_x - 10.0,
                                second_y,
                                8.0,
                                8.0,
                                u32::MAX,
                            );
                        }
                        // `extractClampedString`: the description ends before the mode.
                        let max = mode_x.unwrap_or(rx + ROW_WIDTH - 38.0 - 20.0);
                        let description = clamp_text(atlas, &server.motd, max - text_x);
                        batch.text(atlas, &description, text_x, second_y, GREY, true);
                    }
                    // `extractThirdLine`: other people's Realms name their owner; the
                    // owner's own expired Realm says so in -2142128.
                    let self_owned = session().is_some_and(|me| server.owned_by(me.uuid));
                    let third_y = y + 23.0;
                    if !self_owned {
                        batch.text(
                            atlas,
                            server.owner.as_deref().unwrap_or(""),
                            text_x,
                            third_y,
                            GREY,
                            true,
                        );
                    } else if server.expired {
                        let text = if server.expired_trial {
                            t("mco.selectServer.expiredTrial")
                        } else {
                            t("mco.selectServer.expiredList")
                        };
                        batch.text(atlas, &text, text_x, third_y, 0xFF50_50DF, true);
                    }
                    // `extractStatusLights`: expired, closed, the owner's Realm with under
                    // a week left, or open; their tooltips hang off the light in
                    // [`Screen::draw_tooltip`].
                    let light = if server.expired {
                        Some("gui/sprites/realm_status/expired")
                    } else if server.state == "CLOSED" {
                        Some("gui/sprites/realm_status/closed")
                    } else if self_owned && server.days_left < 7 {
                        Some("gui/sprites/realm_status/expires_soon")
                    } else if server.is_open() {
                        Some("gui/sprites/realm_status/open")
                    } else {
                        None
                    };
                    if let Some(light) = light
                        && atlas.sprites.contains_key(light)
                    {
                        batch.sprite_scaled(
                            atlas,
                            light,
                            rx + ROW_WIDTH - 17.0,
                            y + 2.0,
                            10.0,
                            28.0,
                            u32::MAX,
                        );
                    }
                    // `ServerEntry.extractOnlinePlayers`: up to the row's end, 9x9 faces
                    // 12 apart (`9 * count + 3 * (count - 1)` wide, ending 21 in).
                    if let Some(players) = self.live_players.get(&server.id)
                        && !players.is_empty()
                    {
                        let count = players.len() as f32;
                        let mut px = rx + ROW_WIDTH - 21.0 - (9.0 * count + 3.0 * (count - 1.0));
                        for uuid in players {
                            if let Some(face) =
                                self.face_sprite(batch, atlas, Some(uuid), face_slot)
                            {
                                batch.sprite_scaled(
                                    atlas,
                                    &face,
                                    px,
                                    y + ROW_HEIGHT - 13.0,
                                    9.0,
                                    9.0,
                                    u32::MAX,
                                );
                            }
                            face_slot += 1;
                            px += 12.0;
                        }
                    }
                }
                batch.clip_since(first, 0.0, top, w, bottom);
                // `AbstractSelectionList.getScrollbarPosition`: rowRight + 6 + 2.
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    rx + ROW_WIDTH + 8.0,
                    top,
                    bottom,
                    content,
                    amount,
                );
            }
        }
    }

    /// `Entry.extractRealmStatus`'s tooltip: the hovered status light names the Realm's
    /// state. Drawn after the buttons, so nothing covers it (as `MultiplayerScreen`'s).
    pub fn draw_tooltip(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        (w, h): (f32, f32),
    ) {
        // `RealmsHeader.setPendingInvites`/`setNews` tooltips, and
        // `RealmsMainScreen.updateButtonStates`' closed-Realm Play hint. Both screens
        // share the header; only the list has the Play button.
        if matches!(self.subscreen, SubScreen::Main | SubScreen::AddRealm { .. }) {
            let cx = (w / 2.0).floor();
            let invite = [cx + 110.0, 12.0, 20.0, 20.0];
            let news = [cx + 134.0, 12.0, 20.0, 20.0];
            if crate::ui::hovered(cursor, invite[0], invite[1], 20.0, 20.0) {
                let key = if self.pending_invites == 0 {
                    "mco.invites.nopending"
                } else {
                    "mco.invites.pending"
                };
                crate::ui::tooltip(batch, atlas, &[Text::translate(key, &[])], cursor);
            } else if crate::ui::hovered(cursor, news[0], news[1], 20.0, 20.0) {
                crate::ui::tooltip(batch, atlas, &[Text::translate("mco.news", &[])], cursor);
            }
            if matches!(self.subscreen, SubScreen::Main)
                && self.layout_state() == LayoutState::List
                && crate::ui::hovered(cursor, cx - 154.0, h - 55.0, 100.0, 20.0)
                && self
                    .selected_server()
                    .is_some_and(|server| server.state == "CLOSED" && !server.expired)
            {
                crate::ui::tooltip(
                    batch,
                    atlas,
                    &[Text::translate("mco.play.button.realm.closed", &[])],
                    cursor,
                );
            }
        }
        // `RealmsSettingsTab`'s widget tooltips (`nameEdit.setTooltip`, the distance
        // options' `cachedConstantTooltip`) and `setTabTooltip(3, ...)`: drawn last, so
        // the scrollbar and the widgets cannot cover them.
        if let SubScreen::Configure {
            server,
            tab: ConfigureTab::Settings,
            settings: Some(draft),
            tier,
            ..
        } = &self.subscreen
        {
            let (bar_x, tab_w) = tab_geometry(w);
            if server.expired
                && crate::ui::hovered(cursor, bar_x + 3.0 * tab_w, 0.0, tab_w, TAB_HEIGHT)
            {
                crate::ui::tooltip(
                    batch,
                    atlas,
                    &[Text::translate("mco.configure.world.settings.expired", &[])],
                    cursor,
                );
            }
            let (rows, content_h) = settings_rows(matches!(tier, Some(Ok(_))));
            let top = settings_column_top(h, content_h);
            let max_scroll = (content_h - (h - 24.0 - 33.0)).max(0.0);
            let scroll = self.settings_scroll.amount.min(max_scroll);
            let left = (w / 2.0).floor() - 106.0;
            let label_y = |row: usize| top + rows[row] + SETTINGS_CELL_PADDING - scroll;
            let widget_y =
                |row: usize| label_y(row) + SETTINGS_LABEL_HEIGHT + SETTINGS_LABEL_SPACING;
            // The `ScrollableLayout` scissor hides a widget outside the view.
            let (view_top, view_bottom) = (24.0, h - 33.0);
            let visible = |y: f32| y >= view_top && y + SETTINGS_WIDGET_HEIGHT <= view_bottom;
            let name_y = widget_y(0);
            if !realm_name_valid(&draft.name)
                && visible(name_y)
                && crate::ui::hovered(cursor, left, name_y, 212.0, SETTINGS_WIDGET_HEIGHT)
            {
                crate::ui::tooltip(
                    batch,
                    atlas,
                    &[Text::translate(
                        "mco.configure.world.name.validation.whitespace",
                        &[],
                    )],
                    cursor,
                );
            } else if let Some(Ok(config)) = tier.as_ref() {
                for (row, range, picked, key) in [
                    (
                        2,
                        config.render_distance.as_ref(),
                        draft.render_distance,
                        "mco.configure.world.renderDistance.tooltip",
                    ),
                    (
                        3,
                        config.sim_distance.as_ref(),
                        draft.simulation_distance,
                        "mco.configure.world.simulationDistance.tooltip",
                    ),
                ] {
                    if range.is_none() || picked.is_none() {
                        continue;
                    }
                    let y = widget_y(row);
                    if visible(y)
                        && crate::ui::hovered(cursor, left, y, 212.0, SETTINGS_WIDGET_HEIGHT)
                    {
                        crate::ui::tooltip(batch, atlas, &[Text::translate(key, &[])], cursor);
                        break;
                    }
                }
            }
        }
        // The list's own tooltips only on the list: another screen's widgets may sit over
        // the rows' coordinates.
        if !matches!(self.subscreen, SubScreen::Main) {
            return;
        }
        let servers = match &self.state {
            FetchState::Loaded(servers) if !servers.is_empty() => servers,
            _ => return,
        };
        let footer_h = main_footer_h(self.layout_state());
        let (top, bottom) = (HEADER_HEIGHT, h - footer_h);
        let rx = ((w - ROW_WIDTH) / 2.0).floor();
        let amount = self.main_scroll.amount;
        let notice = if self.notice().is_some() {
            self.notice_height.get()
        } else {
            0.0
        };
        let me = session().map(|s| s.uuid);
        for (i, server) in servers.iter().enumerate() {
            if server.state == "UNINITIALIZED" {
                continue;
            }
            let y = top + 2.0 + notice + i as f32 * ROW_HEIGHT - amount;
            if y + ROW_HEIGHT <= top || y >= bottom {
                continue;
            }
            // `extractOnlinePlayers`: the faces' strip takes the tooltip before the
            // status light does (it answers true and returns).
            if let Some(players) = self.live_players.get(&server.id)
                && !players.is_empty()
            {
                let count = players.len() as f32;
                let width = 9.0 * count + 3.0 * (count - 1.0);
                let start = rx + ROW_WIDTH - 21.0 - width;
                if cursor.0 >= start
                    && cursor.0 <= start + width
                    && cursor.1 >= y + ROW_HEIGHT - 13.0
                    && cursor.1 <= y + ROW_HEIGHT - 4.0
                {
                    crate::ui::tooltip(
                        batch,
                        atlas,
                        &[Text::translate("mco.onlinePlayers", &[])],
                        cursor,
                    );
                    break;
                }
            }
            let light = [rx + ROW_WIDTH - 17.0, y + 2.0, 10.0, 28.0];
            if cursor.0 < light[0]
                || cursor.0 >= light[0] + light[2]
                || cursor.1 < light[1]
                || cursor.1 >= light[1] + light[3]
            {
                continue;
            }
            // The light's priority order decides the text: expired, closed, the owner's
            // Realm with under a week left, or open.
            let self_owned = me.is_some_and(|me| server.owned_by(me));
            let text = if server.expired {
                Some(Text::translate("mco.selectServer.expired", &[]))
            } else if server.state == "CLOSED" {
                Some(Text::translate("mco.selectServer.closed", &[]))
            } else if self_owned && server.days_left < 7 {
                Some(if server.days_left <= 0 {
                    Text::translate("mco.selectServer.expires.soon", &[])
                } else if server.days_left == 1 {
                    Text::translate("mco.selectServer.expires.day", &[])
                } else {
                    Text::translate(
                        "mco.selectServer.expires.days",
                        &[Text::literal(server.days_left.to_string())],
                    )
                })
            } else if server.is_open() {
                Some(Text::translate("mco.selectServer.open", &[]))
            } else {
                None
            };
            if let Some(text) = text {
                crate::ui::tooltip(batch, atlas, &[text], cursor);
            }
            break;
        }
    }
}
