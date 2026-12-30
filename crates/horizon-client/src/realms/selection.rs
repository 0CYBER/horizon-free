use super::*;

impl Screen {
    pub(super) fn click_list(&mut self, x: f32, y: f32, (w, h): (f32, f32)) -> Outcome {
        // `RealmsBackupScreen.Entry`: its Restore and Changes buttons first, then the row
        // itself opens the metadata screen.
        if matches!(self.subscreen, SubScreen::Backups { .. }) {
            let id = self
                .backup_row_buttons
                .borrow()
                .iter()
                .find(|([bx, by, bw, bh], _)| x >= *bx && x < bx + bw && y >= *by && y < by + bh)
                .map(|(_, id)| *id);
            if let Some(id) = id {
                return self.click(Some(id), x, y, (w, h));
            }
            // The row itself only takes the selection; the Changes button opens the
            // metadata screen (`ContainerObjectSelectionList.mouseClicked`).
            if let SubScreen::Backups {
                backups: Some(Ok(list)),
                scroll,
                selected,
                ..
            } = &mut self.subscreen
            {
                let rx = ((w - ROW_WIDTH) / 2.0).floor();
                if x >= rx && x < rx + ROW_WIDTH && y >= 33.0 && y < h - 33.0 {
                    let row = ((y - 33.0 - 2.0 + scroll.amount) / ROW_HEIGHT).floor();
                    if row >= 0.0 && (row as usize) < list.len() {
                        *selected = Some(row as usize);
                    }
                }
            }
            return Outcome::None;
        }
        // `RealmsPendingInvitesScreen`'s list: a press takes the row's selection
        // (`ContainerObjectSelectionList.mouseClicked`); the accept/reject buttons are
        // hit-tested before this.
        if let SubScreen::PendingInvites {
            invites: Some(Ok(list)),
            scroll,
            selected,
            ..
        } = &mut self.subscreen
        {
            let (top, bottom) = (33.0, h - 33.0);
            let rx = ((w - 280.0) / 2.0).floor();
            if x >= rx && x < rx + 280.0 && y >= top && y < bottom {
                let row = ((y - top - 2.0 + scroll.amount) / ROW_HEIGHT).floor();
                if row >= 0.0 {
                    let row = row as usize;
                    if row < list.len() {
                        *selected = Some(row);
                    }
                }
            }
            return Outcome::None;
        }
        // `RealmsSelectWorldTemplateScreen.WorldTemplateList.mouseClicked`: the empty
        // list's link asks before opening the content-creation page.
        if matches!(self.subscreen, SubScreen::TemplateList { .. }) {
            let [lx, ly, lw, lh] = self.template_link_rect.get();
            if lw > 0.0 && x >= lx && x < lx + lw && y >= ly && y < ly + lh {
                self.open_link(REALMS_CONTENT_CREATION.to_owned());
                return Outcome::None;
            }
        }
        // `ObjectSelectionList.mouseClicked`: a product-page row takes the selection (and
        // the focus); its rectangles are the ones the draw wrapped the text into.
        if let SubScreen::AddRealm { rows, .. } = &self.subscreen {
            let row = rows
                .borrow()
                .iter()
                .position(|[rx, ry, rw, rh]| x >= *rx && x < rx + rw && y >= *ry && y < ry + rh);
            if let Some(row) = row {
                self.pdp_row = Some(row);
                self.list_clicked = true;
                return Outcome::None;
            }
        }
        if let Some(tile) = self.reset_tile_at(x, y, (w, h)) {
            return self.click(Some(70 + tile as u8), x, y, (w, h));
        }
        if matches!(self.subscreen, SubScreen::ResetWorld { .. }) {
            return Outcome::None;
        }
        // `Entry.mouseClicked` checks its two link buttons before the list; the question
        // (`ConfirmLinkScreen.confirmLink`) is asked by the popup.
        let link = match &self.subscreen {
            SubScreen::TemplateList {
                templates, icons, ..
            } => icons.borrow().iter().find_map(|(row, rect, trailer)| {
                let [ix, iy, iw, ih] = *rect;
                if x < ix || x >= ix + iw || y < iy || y >= iy + ih {
                    return None;
                }
                let template = templates.get(*row)?;
                if *trailer {
                    template.trailer.clone()
                } else {
                    template.link.clone()
                }
            }),
            _ => None,
        };
        if let Some(link) = link {
            self.open_link(link);
            return Outcome::None;
        }
        // The template and upload lists pick a row; a double click selects the template at
        // once (`Entry.mouseClicked`'s `doubleClick && isFocused`). The task screen has
        // replaced the list while the minigame switch runs, so nothing is picked then.
        let picked = match &self.subscreen {
            SubScreen::TemplateList {
                group,
                templates,
                scroll,
                select,
                ..
            } if select.is_none() => {
                let top = if group.is_none() { 59.0 } else { 33.0 };
                row_at(x, y, w, top, h - 33.0, TEMPLATE_ROW, scroll.amount)
                    .filter(|row| *row < templates.len())
                    .map(|row| (row, true))
            }
            SubScreen::UploadSelect {
                worlds,
                scroll,
                query,
                ..
            } => {
                // `RealmsSelectFileToUploadScreen`: 270-wide rows from y 33 to H - 33,
                // the list filtered by the search box.
                let (top, bottom) = (33.0, h - 33.0);
                let rx = ((w - 270.0) / 2.0).floor();
                let shown = worlds
                    .iter()
                    .filter(|world| upload_matches(world, query))
                    .count();
                if y < top || y >= bottom || x < rx || x >= rx + 270.0 {
                    None
                } else {
                    let row = ((y - top - 2.0 + scroll.amount) / ROW_HEIGHT).floor();
                    (row >= 0.0)
                        .then_some(row as usize)
                        .filter(|row| *row < shown)
                        .map(|row| (row, false))
                }
            }
            _ => None,
        };
        if let Some((row, template)) = picked {
            let now = SystemTime::now();
            // `MouseHandler.DOUBLE_CLICK_THRESHOLD_MS`.
            let double = matches!(self.last_click, Some((last, at)) if last == row
                && now.duration_since(at).is_ok_and(|d| d.as_millis() < 250));
            self.last_click = Some((row, now));
            match &mut self.subscreen {
                SubScreen::TemplateList { selected, .. } => *selected = Some(row),
                SubScreen::UploadSelect { selected, .. } => *selected = Some(row),
                _ => {}
            }
            if double && template {
                self.select_template();
            } else if double
                && let SubScreen::UploadSelect {
                    server,
                    slot,
                    worlds,
                    query,
                    creation,
                    ..
                } = &self.subscreen
            {
                // `WorldListEntry.mouseClicked`'s double click runs `onEntryInteract`,
                // which opens `RealmsUploadScreen` for that level.
                let world = worlds
                    .iter()
                    .filter(|world| upload_matches(world, query))
                    .nth(row)
                    .cloned();
                if let Some(world) = world {
                    let (server, slot, creation) = (server.clone(), *slot, creation.clone());
                    self.start_upload(server, slot, world, creation);
                }
            }
            return Outcome::None;
        }
        if !matches!(self.subscreen, SubScreen::Main) {
            return Outcome::None;
        }
        let footer_h = main_footer_h(self.layout_state());
        let (top, bottom) = (HEADER_HEIGHT, h - footer_h);
        let rx = ((w - ROW_WIDTH) / 2.0).floor();
        if y < top || y > bottom || x < rx || x > rx + ROW_WIDTH {
            return Outcome::None;
        }
        // `NotificationMessageEntry.mouseClicked`: its dismiss cross, then its open button;
        // a press anywhere on the entry stays there. The entry scrolls with the list.
        let amount = self.main_scroll.amount;
        let notice_height = self.notice_height.get();
        if y < top + 2.0 + notice_height - amount {
            let [open, dismiss] = self.notice_rects.get();
            let inside = |r: [f32; 4]| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3];
            if inside(dismiss) {
                if let Some(uuid) = self.notice().map(|notification| notification.uuid.clone()) {
                    self.dismiss_notification(&uuid);
                }
            } else if inside(open)
                && let Some(url) = self
                    .notice()
                    .and_then(|notification| notification.url.clone())
            {
                self.open_link(url);
            }
            // `AbstractSelectionList.setSelected(entry)`: the notice entry takes the
            // selection, so no server is selected and the footer's buttons go grey.
            self.selected = None;
            return Outcome::None;
        }
        let row = ((y - top - 2.0 - notice_height - amount) / ROW_HEIGHT).floor();
        let Some(row) = usize::try_from(row as i64)
            .ok()
            .filter(|row| *row < self.servers().len())
        else {
            return Outcome::None;
        };
        let Some(selected) = self.servers().get(row).cloned() else {
            return Outcome::None;
        };
        if selected.state == "UNINITIALIZED" {
            // `ServerEntry.mouseClicked`: a single click here creates rather than plays.
            // `RealmsCreateRealmScreen`'s fields start empty (no prefill from the entry).
            self.subscreen = SubScreen::CreateRealm {
                name: String::new(),
                description: String::new(),
                server: selected,
                on_description: false,
                error: None,
            };
            return Outcome::None;
        }
        let can_play = can_play(&selected, session().map(|s| s.uuid));
        let now = SystemTime::now();
        let double = matches!(self.last_click, Some((last, at)) if last == row
            && now.duration_since(at).is_ok_and(|d| d.as_millis() < 250));
        self.selected = Some(row);
        self.last_click = Some((row, now));
        if double && can_play {
            return self.play_selected();
        }
        Outcome::None
    }

    /// The product page's list is on screen: a Tab stop, and the arrows' target while no
    /// button has the keyboard (`ObjectSelectionList`).
    pub fn pdp_list(&self) -> bool {
        matches!(self.subscreen, SubScreen::AddRealm { .. })
    }

    /// A list takes the keyboard while no button has it: the server list on the main
    /// screen, the product page's rows behind Add Realm.
    pub fn list_stop(&self) -> bool {
        // Every `ObjectSelectionList` is a keyboard stop: its Enter is the row's action.
        matches!(
            self.subscreen,
            SubScreen::Main
                | SubScreen::UploadSelect { .. }
                | SubScreen::TemplateList { select: None, .. }
                | SubScreen::RegionPreference { .. }
        ) || self.pdp_list()
    }

    /// `ObjectSelectionList.nextFocusPath` over the server list: from no row an arrow takes
    /// the near end, as `nextEntry` does.
    pub fn main_arrow(&mut self, up: bool) -> bool {
        if !matches!(self.subscreen, SubScreen::Main) {
            return false;
        }
        let len = self.servers().len();
        if len == 0 {
            return false;
        }
        self.selected = Some(match self.selected {
            None if up => len - 1,
            None => 0,
            Some(row) if up => row.saturating_sub(1),
            Some(row) => (row + 1).min(len - 1),
        });
        true
    }

    /// `ServerEntry.keyPressed`'s Enter: an uninitialized entry creates a Realm, a playable
    /// one plays; any other row does nothing.
    pub fn activate_selected(&mut self) -> Outcome {
        // `ObjectSelectionList.Entry.keyPressed`'s `isSelection` for the other lists.
        match &self.subscreen {
            SubScreen::UploadSelect { .. } => {
                self.upload_selected();
                return Outcome::None;
            }
            SubScreen::TemplateList {
                select: None,
                selected: Some(_),
                ..
            } => {
                self.select_template();
                return Outcome::None;
            }
            SubScreen::RegionPreference {
                selected: Some(_), ..
            } => {
                return self.click(Some(87), 0.0, 0.0, (854.0, 480.0));
            }
            _ => {}
        }
        if !matches!(self.subscreen, SubScreen::Main) {
            return Outcome::None;
        }
        let Some(server) = self.selected_server().cloned() else {
            return Outcome::None;
        };
        if server.state == "UNINITIALIZED" {
            self.subscreen = SubScreen::CreateRealm {
                name: String::new(),
                description: String::new(),
                server,
                on_description: false,
                error: None,
            };
            return Outcome::None;
        }
        // `ServerEntry.keyPressed`: `isSelection` plays only when
        // `shouldPlayButtonBeActive` says so.
        if can_play(&server, session().map(|s| s.uuid)) {
            self.start_join(server)
        } else {
            Outcome::None
        }
    }

    /// `ObjectSelectionList.nextFocusPath`'s `ArrowNavigation` over the product page: with
    /// no row selected an arrow takes the near end, as `nextEntry` does.
    pub fn pdp_arrow(&mut self, up: bool) -> bool {
        if !self.pdp_list() {
            return false;
        }
        let len = pdp_entries().len();
        let row = match self.pdp_row {
            None if up => len - 1,
            None => 0,
            Some(row) if up => row.saturating_sub(1),
            Some(row) => (row + 1).min(len - 1),
        };
        self.pdp_row = Some(row);
        true
    }

    /// The click just taken was on a product-page row, so the keyboard focus moves to the
    /// list (`AbstractSelectionList.mouseClicked` → `setFocused`).
    pub fn take_list_click(&mut self) -> bool {
        std::mem::take(&mut self.list_clicked)
    }

    /// `AbstractScrollArea.mouseScrolled` over the product page's list, the template and
    /// upload lists.
    pub fn wheel(&mut self, delta: f32, cursor: (f32, f32), (w, h): (f32, f32)) {
        if self.wheel_players(delta, cursor, (w, h)) {
            return;
        }
        if let SubScreen::AddRealm {
            scroll, content, ..
        } = &mut self.subscreen
        {
            // The PdpList fills 44..h-33; `AbstractScrollArea.defaultSettings` scrolls
            // it by `entryHeight / 2` = 22.
            let (top, bottom) = (44.0, h - 33.0);
            if cursor.1 < top || cursor.1 >= bottom {
                return;
            }
            scroll.wheel(delta, 22.0, top, bottom, content.get());
            return;
        }
        // `RealmsSettingsTab`'s `ScrollableLayout`: the column scrolls when it is taller
        // than the tab area (`setMaxHeight(getContentHeight())`).
        if let SubScreen::Configure {
            tab: ConfigureTab::Settings,
            tier,
            ..
        } = &self.subscreen
        {
            let content = settings_rows(matches!(tier, Some(Ok(_)))).1;
            let (top, bottom) = (24.0, h - 33.0);
            if cursor.1 >= top && cursor.1 < bottom {
                self.settings_scroll
                    .wheel(delta, 10.0, top, bottom, content);
            }
            return;
        }
        // `ObjectSelectionList` scrolls: the server list and the pending invites too.
        let scrolled = match &self.subscreen {
            SubScreen::Main => {
                let footer_h = main_footer_h(self.layout_state());
                let (top, bottom) = (HEADER_HEIGHT, h - footer_h);
                let notice = if self.notice().is_some() {
                    self.notice_height.get()
                } else {
                    0.0
                };
                Some((
                    top,
                    bottom,
                    notice + self.servers().len() as f32 * ROW_HEIGHT,
                    ROW_HEIGHT,
                ))
            }
            SubScreen::PendingInvites { invites, .. } => Some((
                33.0,
                h - 33.0,
                invites
                    .as_ref()
                    .and_then(|i| i.as_ref().ok())
                    .map_or(0.0, |list| list.len() as f32)
                    * ROW_HEIGHT,
                ROW_HEIGHT,
            )),
            SubScreen::RegionPreference { regions, .. } => Some((
                33.0,
                h - 33.0,
                region_rows(regions).len() as f32 * 16.0,
                16.0,
            )),
            // `RealmsBackupScreen` / `RealmsBackupInfoScreen`: 36-tall rows from 33.
            SubScreen::Backups {
                backups: Some(Ok(list)),
                ..
            } => Some((33.0, h - 33.0, list.len() as f32 * ROW_HEIGHT, ROW_HEIGHT)),
            SubScreen::BackupInfo { backup, .. } => {
                Some((33.0, h - 33.0, backup.change_list.len() as f32 * 36.0, 36.0))
            }
            _ => None,
        };
        if let Some((top, bottom, content, height)) = scrolled
            && cursor.1 >= top
            && cursor.1 < bottom
        {
            match &mut self.subscreen {
                SubScreen::Main => {
                    self.main_scroll
                        .wheel(delta, height / 2.0, top, bottom, content);
                }
                SubScreen::PendingInvites { scroll, .. } => {
                    scroll.wheel(delta, height / 2.0, top, bottom, content);
                }
                SubScreen::RegionPreference { scroll, .. } => {
                    scroll.wheel(delta, height / 2.0, top, bottom, content);
                }
                _ => {}
            }
            return;
        }
        let (top, bottom, content, height) = match &self.subscreen {
            SubScreen::TemplateList {
                group, templates, ..
            } => (
                if group.is_none() { 59.0 } else { 33.0 },
                h - 33.0,
                templates.len() as f32 * TEMPLATE_ROW,
                TEMPLATE_ROW,
            ),
            SubScreen::UploadSelect { worlds, query, .. } => {
                // The draw's rows run from the 33-tall header to the 33-tall footer.
                (
                    33.0,
                    h - 33.0,
                    worlds
                        .iter()
                        .filter(|world| upload_matches(world, query))
                        .count() as f32
                        * ROW_HEIGHT,
                    ROW_HEIGHT,
                )
            }
            _ => return,
        };
        if cursor.1 < top || cursor.1 >= bottom {
            return;
        }
        match &mut self.subscreen {
            SubScreen::TemplateList { scroll, .. }
            | SubScreen::UploadSelect { scroll, .. }
            | SubScreen::Backups { scroll, .. }
            | SubScreen::BackupInfo { scroll, .. } => {
                scroll.wheel(delta, height / 2.0, top, bottom, content);
            }
            _ => {}
        }
    }
}
