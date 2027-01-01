use super::*;

impl Title {
    fn delete_lines(&self, atlas: &HudAtlas, w: f32, world: &WorldEntry) -> Vec<String> {
        let message = translate(
            "selectWorld.deleteWarning",
            "'%s' will be lost forever! (A long time!)",
            &[&world.name],
        );
        wrapped(atlas, &message, w - 50.0)
    }

    fn recovered_lines(&self, atlas: &HudAtlas, w: f32, success: bool) -> Vec<String> {
        let message = if success {
            lang::get_or("recover_world.done.success", "Recovery was successful!")
        } else {
            lang::get_or(
                "recover_world.done.failed",
                "Failed to recover from previous state.",
            )
        };
        wrapped(atlas, &message, w - 50.0)
    }

    pub(super) fn optimize_text() -> String {
        lang::get_or(
            "optimizeWorld.confirm.description",
            "This will attempt to optimize your world by making sure all data is stored in the most recent game format. This can take a very long time, depending on your world. Once done, your world may play faster but will no longer be compatible with older versions of the game. Are you sure you wish to proceed?",
        )
    }

    fn optimize_lines(&self, atlas: &HudAtlas, w: f32) -> Vec<String> {
        wrapped(atlas, &Self::optimize_text(), w - 50.0)
    }

    fn low_disk_lines(&self, atlas: &HudAtlas, w: f32) -> Vec<String> {
        let message = lang::get_or(
            "selectWorld.warning.lowDiskSpace.description",
            "There is not much space left on your device.\nRunning out of disk space while in game can lead to your world being damaged.",
        );
        wrapped(atlas, &message, w - 50.0)
    }

    fn error_lines(&self, atlas: &HudAtlas, w: f32, message: &str) -> Vec<String> {
        message
            .split('\n')
            .flat_map(|line| wrapped(atlas, line, w - 50.0))
            .collect()
    }

    fn warning_lines(&self, atlas: &HudAtlas, w: f32) -> (String, f32, Vec<String>) {
        let message = lang::get_or(
            "multiplayerWarning.message",
            "Caution: Online play is offered by third-party servers that are not owned, operated, or supervised by Mojang Studios or Microsoft. During online play, you may be exposed to unmoderated chat messages or other types of user-generated content that may not be suitable for everyone.",
        );
        // The message sits in a text box `width - 100` wide with 4 px
        // inside, left aligned (FittingMultiLineTextWidget).
        let box_w = w - 100.0;
        let lines = wrapped(atlas, &message, box_w - 8.0);
        (message, box_w, lines)
    }

    fn backup_lines(
        &self,
        atlas: &HudAtlas,
        w: f32,
        downgrade: &Option<String>,
        stem: &Option<StemIssue>,
    ) -> (String, Vec<String>, u32) {
        let (question, warning, color) = Self::backup_text(downgrade, stem);
        let lines = wrapped(atlas, &warning, w - 50.0);
        (question, lines, color)
    }

    /// The `BackupConfirmScreen`'s title, description and title colour.
    pub(super) fn backup_text(
        downgrade: &Option<String>,
        stem: &Option<StemIssue>,
    ) -> (String, String, u32) {
        match (downgrade, stem) {
            (None, Some(StemIssue::Customized)) => (
                lang::get_or(
                    "selectWorld.backupQuestion.customized",
                    "Customized worlds are no longer supported",
                ),
                lang::get_or(
                    "selectWorld.backupWarning.customized",
                    "Unfortunately, we do not support customized worlds in this version of Minecraft. We can still load this world and keep everything the way it was, but any newly generated terrain will no longer be customized. We're sorry for the inconvenience!",
                ),
                u32::MAX,
            ),
            (None, Some(StemIssue::Experimental)) => (
                lang::get_or(
                    "selectWorld.backupQuestion.experimental",
                    "Worlds using Experimental Settings are not supported",
                ),
                lang::get_or(
                    "selectWorld.backupWarning.experimental",
                    "This world uses experimental settings that could stop working at any time. We cannot guarantee it will load or work. Here be dragons!",
                ),
                u32::MAX,
            ),
            (Some(version), _) => (
                lang::get_or(
                    "selectWorld.backupQuestion.downgrade",
                    "Downgrading a world is not supported",
                ),
                translate(
                    "selectWorld.backupWarning.downgrade",
                    "This world was last played in version %s; you are on version %s. Downgrading a world could cause corruption - we cannot guarantee that it will load or work. If you still want to continue, please make a backup.",
                    &[version, &crate::save::VERSION_NAME],
                ),
                rgba(223, 80, 80, 255),
            ),
            (None, None) => (
                lang::get_or(
                    "selectWorld.backupQuestion.file_fixing_required",
                    "Create a backup before upgrading this world?",
                ),
                lang::get_or(
                    "selectWorld.backupWarning.file_fixing_required",
                    "This world needs to be upgraded before you can play it. We strongly suggest creating a backup before continuing in case you experience world corruption.",
                ),
                u32::MAX,
            ),
        }
    }

    fn recovery_lines(
        &self,
        atlas: &HudAtlas,
        w: f32,
        world: &WorldEntry,
        issues: &[Option<crate::save::DatIssue>; 2],
    ) -> (Text, Vec<Text>, Vec<Text>) {
        let dir = self.saves.join(&world.folder);
        let title =
            Text::literal(lang::get_or("recover_world.title", "Failed to load world")).bold();
        let message = format_translation(
            &lang::get_or(
                "recover_world.message",
                "The following issues occurred while trying to read world folder \"%s\".\nIt might be possible to restore the world from an older state or you can report this issue on the bug tracker.",
            ),
            &[Text::colored(world.folder.clone(), GRAY)],
        );
        let message: Vec<Text> = atlas
            .font
            .split_lines(&message, w - 50.0)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        let issues: Vec<Text> = [false, true]
            .into_iter()
            .zip(issues)
            .filter_map(|(old, issue)| recover_info(&dir, old, issue.as_ref()))
            .flat_map(|info| atlas.font.split_lines(&info, w - 50.0))
            .map(|(line, _)| line)
            .collect();
        (title, message, issues)
    }

    fn ban_layout(
        &self,
        atlas: &HudAtlas,
        w: f32,
        h: f32,
        notice: &crate::ban_notice::Notice,
    ) -> crate::confirm_screen::Choice {
        let now = chrono::Utc::now().timestamp_millis();
        let layout = crate::confirm_screen::Choice::new(
            &atlas.font,
            (w, h),
            &notice.title(),
            &notice.message(now),
            3,
            100.0,
        );
        self.ban_buttons
            .set([layout.buttons[0], layout.buttons[1], layout.buttons[2]]);
        layout
    }

    /// Compute the same text-dependent button positions as drawing, before first input.
    pub(super) fn prepare_child_layout(&self, atlas: &HudAtlas, w: f32, h: f32) {
        let count = match &self.mode {
            Mode::Delete { world } => {
                let lines = self.delete_lines(atlas, w, world);
                lines.len()
            }
            Mode::Recovered { success, .. } => {
                let lines = self.recovered_lines(atlas, w, *success);
                lines.len()
            }
            Mode::OptimizeConfirm { .. } => {
                let lines = self.optimize_lines(atlas, w);
                lines.len()
            }
            Mode::GraphicsApi(prompt) => prompt.lines(atlas, w).1,
            Mode::LowDiskSpace { .. } => {
                let lines = self.low_disk_lines(atlas, w);
                lines.len()
            }
            Mode::Error { message, .. } => {
                let lines = self.error_lines(atlas, w, message);
                lines.len()
            }
            Mode::MultiplayerWarning { .. } => {
                let (_, _, lines) = self.warning_lines(atlas, w);
                lines.len()
            }
            Mode::BackupBeforeUpgrade {
                downgrade, stem, ..
            } => {
                let (_, lines, _) = self.backup_lines(atlas, w, downgrade, stem);
                lines.len()
            }
            Mode::Recover { world, issues } => {
                let (_, message, issues) = self.recovery_lines(atlas, w, world, issues);
                message.len() + issues.len()
            }
            Mode::AdoptBiomeRegions { .. } => wrapped(
                atlas,
                &lang::get("horizon.biome_regions.adopt.description"),
                w - 50.0,
            )
            .len(),
            Mode::MissingBiomeRegions { missing, .. } => {
                wrapped(atlas, &missing_biome_regions::message(missing), w - 50.0).len()
            }
            Mode::Onboarding(_) => onboarding::title_lines(atlas).len(),
            Mode::BanNotice(notice) => {
                self.ban_layout(atlas, w, h, notice);
                return;
            }
            _ => return,
        };
        self.message_lines.set(count);
    }

    /// The question of `Mode::WorldRequest`: its title, then the mod and the save in the message area, which
    /// scrolls when the names are long. Yes and No sit below it, always inside the viewport.
    fn draw_world_request(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        (w, h): (f32, f32),
        world: &WorldEntry,
        mods: &str,
    ) {
        let area = world_request_layout((w, h));
        centered(
            atlas,
            batch,
            &lang::get_or("horizon.world_request.title", "Open a world for a mod?"),
            area.title_y,
            u32::MAX,
        );
        let lines = wrapped(atlas, &world_request_text(mods, world), w - 50.0);
        self.message_lines.set(lines.len());
        let content = lines.len() as f32 * 9.0;
        let mut scroll = self.scroll.get();
        scroll.clamp(area.top, area.bottom, content);
        self.scroll.set(scroll);
        let first = batch.vertices.len();
        for (i, line) in lines.iter().enumerate() {
            centered(
                atlas,
                batch,
                line,
                area.top + i as f32 * 9.0 - world_request_offset(scroll.amount),
                u32::MAX,
            );
        }
        batch.clip_since(first, 0.0, area.top, w, area.bottom);
        crate::ui::scrollbar(
            batch,
            atlas,
            w - 10.0,
            area.top,
            area.bottom,
            content,
            scroll.amount,
        );
    }

    pub fn draw_notice(&self, atlas: &HudAtlas, batch: &mut HudBatch, cursor: (f32, f32)) {
        let (w, h) = (batch.width.ceil(), batch.height.ceil());
        let notice = &lang::get_or(
            "horizon.title.not_affiliated",
            "Not affiliated with Mojang or Microsoft",
        );
        // TitleScreen.init's `PlainTextButton`: the text's width wide, 10
        // high at `height - 10`; `extractContents` underlines it while
        // hovered or focused, and its press opens the credits.
        let tw = HudBatch::text_width(atlas, notice).ceil();
        let rect = [w - tw - 2.0 - super::side_inset(w), h - 10.0, tw, 10.0];
        self.credits_button.set(rect);
        crate::widgets::record_with_id(
            Some(Self::NOTICE_CHILD_ID),
            notice,
            rect,
            true,
            crate::widgets::Kind::Button,
        );
        let inside = cursor.0 >= rect[0]
            && cursor.0 < rect[0] + rect[2]
            && cursor.1 >= rect[1]
            && cursor.1 < rect[1] + rect[3];
        crate::widgets::widget_cursor(inside, true);
        let mut text = Text::literal(notice);
        if inside {
            text = text.underlined();
        }
        batch.text_styled(atlas, &text, rect[0], rect[1], u32::MAX, true);
    }

    /// The notice as plain text over a mod screen replacing the title main
    /// page: same words, same spot, but no button, hover or focus target,
    /// since the credits press is unreachable from the replacement.
    pub fn draw_notice_text(&self, atlas: &HudAtlas, batch: &mut HudBatch) {
        let (w, h) = (batch.width.ceil(), batch.height.ceil());
        let notice = &lang::get_or(
            "horizon.title.not_affiliated",
            "Not affiliated with Mojang or Microsoft",
        );
        let tw = HudBatch::text_width(atlas, notice).ceil();
        let rect = [w - tw - 2.0 - super::side_inset(w), h - 10.0, tw, 10.0];
        batch.text_styled(
            atlas,
            &Text::literal(notice),
            rect[0],
            rect[1],
            u32::MAX,
            true,
        );
    }

    pub fn draw(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        hide_splash: bool,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
    ) {
        self.draw_with_items(atlas, None, batch, cursor, hide_splash, false, phases, None);
    }
    /// [`Title::draw`] with the item models, which draw the item icons of the
    /// Superflat screens the way `GuiGraphicsExtractor.item` does.
    pub fn draw_with_items(
        &self,
        atlas: &HudAtlas,
        items: Option<&crate::item_render::ItemRenderer>,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        hide_splash: bool,
        hide_server_address: bool,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
        decorate_server_row: Option<&mut crate::multiplayer::DecorateServerRow<'_>>,
    ) {
        let (w, h) = (batch.width.ceil(), batch.height.ceil());
        let drawing_main = matches!(self.mode, Mode::Main)
            && self.rules.borrow().is_none()
            && !self.preparing
            && self.confirm_experiments.borrow().is_none()
            && self.experiments.borrow().is_none();
        if !drawing_main {
            self.pause_edition_timer();
        }
        if self.rules.borrow().is_some() {
            self.rules
                .borrow()
                .as_ref()
                .expect("rules screen is open")
                .draw_background(batch, atlas);
            phases(crate::screen_draw::RenderPhase::Background, batch);
            let tooltip = self
                .rules
                .borrow_mut()
                .as_mut()
                .expect("rules screen is open")
                .draw_contents(batch, atlas, cursor);
            phases(crate::screen_draw::RenderPhase::Foreground, batch);
            if let Some(tooltip) = tooltip {
                crate::ui::tooltip(batch, atlas, &tooltip, cursor);
            }
            return;
        }
        if self.preparing {
            // `CreateWorldScreen.openCreateWorldScreen`'s queued
            // `GenericMessageScreen`: the menu background and the message
            // alone, centred, no progress.
            crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
            phases(crate::screen_draw::RenderPhase::Background, batch);
            let text =
                crate::lang::get_or("createWorld.preparing", "Preparing for world creation...");
            let tw = atlas.font.width_text(&Text::literal(text.clone()));
            let (tx, ty) = (w / 2.0 - tw / 2.0, h / 2.0 - 4.5);
            // `FocusableTextWidget.builder(title, font, 12)`: 12 pixels of
            // padding around the text, on a black box with a 1-pixel border.
            let (bx, by) = (tx - 12.0, ty - 12.0);
            let (bw, bh) = (tw + 24.0, 9.0 + 24.0);
            batch.fill(atlas, bx - 1.0, by - 1.0, bw + 2.0, bh + 2.0, 0xFFD0D0D0);
            batch.fill(atlas, bx, by, bw, bh, 0xFF000000);
            batch.text(atlas, &text, tx, ty, u32::MAX, false);
            phases(crate::screen_draw::RenderPhase::Foreground, batch);
            return;
        }
        if let Some(screen) = self.confirm_experiments.borrow().as_ref() {
            return screen.draw(batch, atlas, cursor, phases);
        }
        if let Some(screen) = self.experiments.borrow().as_ref() {
            return screen.draw(batch, atlas, cursor, phases);
        }
        let mut fade_from = None;
        let mut row_tooltip = Vec::new();
        let mut hovered_world_icon = None;
        if crate::widgets::narrating()
            && let Some(info) = self.narration()
        {
            crate::widgets::begin_screen(|| info);
        }
        match &self.mode {
            Mode::Main => {
                phases(crate::screen_draw::RenderPhase::Background, batch);
                if self.title_banner_mode.get().active()
                    && crate::options_ui::HORIZON_EXTRAS.load(std::sync::atomic::Ordering::Relaxed)
                {
                    self.draw_main_logo(atlas, batch, w, h, cursor);
                } else {
                    self.pause_edition_timer();
                    draw_logo(atlas, batch, w);
                }
                if let Some(splash) = self.splash_text(hide_splash) {
                    let tw = HudBatch::text_width(atlas, splash);
                    let start = batch.vertices.len();
                    batch.text(
                        atlas,
                        splash,
                        -(tw / 2.0).floor(),
                        -8.0,
                        rgba(255, 255, 0, 255),
                        true,
                    );
                    let scale = (1.8
                        - (self.started.elapsed().as_secs_f32() * std::f32::consts::TAU)
                            .sin()
                            .abs()
                            * 0.1)
                        * 100.0
                        / (tw + 32.0);
                    let (sin, cos) = (-20.0f32).to_radians().sin_cos();
                    for v in &mut batch.vertices[start..] {
                        let [x, y] = v.pos;
                        v.pos = [
                            w / 2.0 + 123.0 + scale * (x * cos - y * sin),
                            69.0 + scale * (x * sin + y * cos),
                        ];
                    }
                }
                let version = format!("Horizon {} (Rust)", horizon_core::VANILLA_VERSION);
                let left = 2.0 + super::side_inset(w);
                batch.text(atlas, &version, left, h - 10.0, u32::MAX, true);
                // A nightly or a named custom build names itself in the top-left corner, the one spot no
                // button reaches at any GUI scale, so screenshots and reports say which build they come from.
                if let Some(build) = horizon_core::release::build_label() {
                    batch.text(atlas, &build, left, 2.0, u32::MAX, true);
                }
                if !self.is_child_removed(Self::NOTICE_CHILD_ID) {
                    self.draw_notice(atlas, batch, cursor);
                } else {
                    self.credits_button.set([0.0; 4]);
                }
            }
            Mode::Select { worlds, selected } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                centered(
                    atlas,
                    batch,
                    &lang::get_or("selectWorld.title", "Select World"),
                    8.0,
                    u32::MAX,
                );
                let rect = [(w / 2.0).floor() - 100.0, 21.0, 200.0, 20.0];
                let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
                self.caret.borrow_mut().draw_hovered(
                    batch,
                    atlas,
                    (SEARCH, &self.search, 50),
                    rect,
                    self.search_focused,
                    self.started,
                    hovered,
                );
                crate::widgets::name_last_edit_box(|| narration_text("selectWorld.search", &[]));
                if self.search.is_empty() && !self.search_focused {
                    batch.text_styled(
                        atlas,
                        &Text::literal(lang::get_or("gui.selectWorld.search", "Search..."))
                            .italic()
                            .with_color(crate::text::GRAY),
                        (w / 2.0).floor() - 96.0,
                        27.0,
                        u32::MAX,
                        true,
                    );
                }
                // Keep original save indices for selection. An empty search needs no row map.
                let matches = (!self.search.is_empty()).then(|| {
                    self.visible_worlds(worlds)
                        .map(|(i, _)| i)
                        .collect::<Vec<_>>()
                });
                let count = matches.as_ref().map_or(worlds.len(), Vec::len);
                let index = |row: usize| matches.as_ref().map_or(row, |indices| indices[row]);
                let layout = Self::world_list_layout(count, (w, h));
                let (top, bottom, left, content) = layout;
                let mut scroll = self.scroll.get();
                scroll.clamp(top, bottom, content);
                self.scroll.set(scroll);
                let offset = scroll.amount.trunc();
                // AbstractSelectionList: background, rows clipped to the
                // list, separators, scrollbar.
                crate::ui::list_background(batch, atlas, top, bottom, false);
                let first = batch.vertices.len();
                // Entry content sits 2 pixels inside its row.
                let x = left + 2.0;
                let mut slot = 0;
                let hovered = self.world_row_in(count, cursor, layout);
                hovered_world_icon = hovered
                    .filter(|(_, (rx, ry))| (0.0..32.0).contains(rx) && (0.0..32.0).contains(ry))
                    .map(|(r, _)| &worlds[index(r)]);
                // WorldSelectionList: the row under the mouse, else the
                // selected one.
                crate::widgets::narratable(|| {
                    use crate::widgets::{ListKind, Narratable, Row};
                    let row = |r: usize| Row::new(r, world_narration(&worlds[index(r)]));
                    let selected = (0..count).find(|&r| Some(index(r)) == *selected);
                    Narratable::list(
                        ListKind::Object,
                        count,
                        hovered.map(|(r, _)| row(r)),
                        selected.map(row),
                        [0.0, top, w, bottom - top],
                    )
                    .key(crate::widgets::key_of(&"select_world/worlds"))
                });
                for row in 0..count {
                    let y = top + 4.0 + row as f32 * ROW_HEIGHT - offset;
                    if y + 32.0 <= top || y >= bottom {
                        continue;
                    }
                    let i = index(row);
                    let world = &worlds[i];
                    let mid = y - 2.0 + ROW_HEIGHT / 2.0;
                    if mid > top && mid < bottom {
                        let rect = [x - 2.0, y - 2.0, ROW_WIDTH, ROW_HEIGHT];
                        // The control socket's widget tree names the row.
                        crate::widgets::record_as(
                            &world.name,
                            rect,
                            true,
                            crate::widgets::Kind::Row,
                        );
                        crate::widgets::target_as(rect, crate::widgets::Kind::Row);
                    }
                    // extractSelection: white once the list has focus.
                    if *selected == Some(i) {
                        batch.fill(atlas, x - 2.0, y - 2.0, ROW_WIDTH, ROW_HEIGHT, u32::MAX);
                        batch.fill(
                            atlas,
                            x - 1.0,
                            y - 1.0,
                            ROW_WIDTH - 2.0,
                            ROW_HEIGHT - 2.0,
                            rgba(0, 0, 0, 255),
                        );
                    }
                    batch.text(atlas, &world.name, x + 35.0, y + 1.0, u32::MAX, true);
                    let date: chrono::DateTime<chrono::Local> = world.modified.into();
                    let line = format!("{} ({})", world.folder, date.format("%d/%m/%Y, %H:%M"));
                    batch.text(
                        atlas,
                        &line,
                        x + 35.0,
                        y + 12.0,
                        rgba(128, 128, 128, 255),
                        true,
                    );
                    let details = world_info(world);
                    batch.text_styled(
                        atlas,
                        &details,
                        x + 35.0,
                        y + 21.0,
                        rgba(128, 128, 128, 255),
                        true,
                    );
                    self.icon(atlas, batch, world, slot, x, y);
                    slot = (slot + 1) % crate::hud::WORLD_ICON_SLOTS;
                    // WorldListEntry.extractContent: a hovered row dims its
                    // icon under the join arrow, lit under the pointer.
                    if hovered.is_some_and(|(r, _)| r == row) {
                        batch.fill(atlas, x, y, 32.0, 32.0, 0xA0909090);
                        let on_icon = hovered_world_icon.is_some();
                        // The icon says what a click does.
                        let names: &[&str] = if world.corrupted {
                            &["error", "marked_join"]
                        } else if world.disabled() {
                            &["error"]
                        } else if world.downgrade {
                            &["marked_join", "error"]
                        } else if world.should_backup() {
                            &["marked_join"]
                        } else {
                            &["join"]
                        };
                        let lit = if on_icon { "_highlighted" } else { "" };
                        for name in names {
                            let sprite = format!("gui/sprites/world_list/{name}{lit}");
                            batch.sprite_scaled(atlas, &sprite, x, y, 32.0, 32.0, u32::MAX);
                        }
                    }
                }
                // Clip list quads, including their UVs, to the content area.
                for quad in batch.vertices[first..].as_chunks_mut::<6>().0 {
                    let low = quad.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
                    let high = quad
                        .iter()
                        .map(|v| v.pos[1])
                        .fold(f32::NEG_INFINITY, f32::max);
                    let uv_top = quad.iter().map(|v| v.uv[1]).fold(f32::INFINITY, f32::min);
                    let uv_bot = quad
                        .iter()
                        .map(|v| v.uv[1])
                        .fold(f32::NEG_INFINITY, f32::max);
                    for v in quad {
                        v.pos[1] = v.pos[1].clamp(top, bottom);
                        if high > low {
                            v.uv[1] = uv_top + (uv_bot - uv_top) * (v.pos[1] - low) / (high - low);
                        }
                    }
                }
                crate::ui::separators(batch, atlas, top, bottom, false);
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    left + ROW_WIDTH + 8.0,
                    top,
                    bottom,
                    content,
                    scroll.amount,
                );
            }
            Mode::Create {
                name,
                seed,
                focus,
                options,
                ..
            } => self.draw_create(atlas, batch, cursor, name, seed, *focus, options, phases),
            Mode::CreateFlat { flat, .. } => {
                flat::draw(self, atlas, items, batch, cursor, flat, phases)
            }
            Mode::CreateBuffet { buffet, .. } => {
                buffet::draw(self, atlas, batch, cursor, buffet, phases)
            }
            Mode::CreatePreset { .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
            }
            Mode::Edit { name, focused, .. } => {
                self.draw_edit(atlas, batch, cursor, (w, h), name, *focused, phases)
            }
            Mode::AdoptBiomeRegions { .. } => self.draw_adopt_regions(atlas, batch, (w, h), phases),
            Mode::Delete { world } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let lines = self.delete_lines(atlas, w, world);
                self.message_lines.set(lines.len());
                let top = confirm_top(h, lines.len());
                centered(
                    atlas,
                    batch,
                    &lang::get_or(
                        "selectWorld.deleteQuestion",
                        "Are you sure you want to delete this world?",
                    ),
                    top,
                    u32::MAX,
                );
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, top + 17.0 + i as f32 * 9.0, u32::MAX);
                }
            }
            Mode::Recover { world, issues } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let (title, message, issues) = self.recovery_lines(atlas, w, world, issues);
                self.message_lines.set(message.len() + issues.len());
                let row = recover_buttons_top(h, message.len() + issues.len());
                let top = row - 8.0 - 8.0 - (message.len() + issues.len()) as f32 * 9.0 - 8.0 - 9.0;
                let center =
                    |text: &Text| (w / 2.0).floor() - (atlas.font.width_text(text) / 2.0).floor();
                batch.text_styled(atlas, &title, center(&title), top, u32::MAX, true);
                let mut y = top + 17.0;
                for line in &message {
                    batch.text_styled(atlas, line, center(line), y, u32::MAX, true);
                    y += 9.0;
                }
                // The issues widget is left aligned, the widget centred.
                let width = issues
                    .iter()
                    .map(|l| atlas.font.width_text(l))
                    .fold(0.0, f32::max);
                let x = (w / 2.0).floor() - (width / 2.0).floor();
                for line in &issues {
                    batch.text_styled(atlas, line, x, y + 8.0, u32::MAX, true);
                    y += 9.0;
                }
            }
            Mode::Recovered { success, .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let title = lang::get_or("recover_world.done.title", "Recovery done");
                let lines = self.recovered_lines(atlas, w, *success);
                self.message_lines.set(lines.len());
                // ConfirmScreen centres its column; AlertScreen puts the title at 70, the text at 90.
                let (top, text_top) = if *success {
                    let top = confirm_top(h, lines.len());
                    (top, top + 17.0)
                } else {
                    (70.0, 90.0)
                };
                centered(atlas, batch, &title, top, u32::MAX);
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, text_top + i as f32 * 9.0, u32::MAX);
                }
            }
            Mode::BackupBeforeUpgrade {
                downgrade, stem, ..
            } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                // BackupStatus.DOWNGRADE is severe: its question is red (-2142128).
                let (question, lines, color) = self.backup_lines(atlas, w, downgrade, stem);
                self.message_lines.set(lines.len());
                // BackupConfirmScreen.extractRenderState: the title at 50, the text from 70.
                centered(atlas, batch, &question, 50.0, color);
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, 70.0 + i as f32 * 9.0, u32::MAX);
                }
            }
            Mode::OptimizeConfirm { erase_cache, .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let lines = self.optimize_lines(atlas, w);
                self.message_lines.set(lines.len());
                centered(
                    atlas,
                    batch,
                    &lang::get_or("optimizeWorld.confirm.title", "Optimize World"),
                    50.0,
                    u32::MAX,
                );
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, 70.0 + i as f32 * 9.0, u32::MAX);
                }
                // The Checkbox: at `width / 2 - 155 + 80`, `76 + textSize`.
                let label = lang::get_or("selectWorld.backupEraseCache", "Erase Cached Data");
                let width = BOX + 4.0 + HudBatch::text_width(atlas, &label).ceil();
                let x = (w / 2.0).floor() - 155.0 + 80.0;
                let y = 76.0 + (lines.len() as f32 + 1.0) * 9.0;
                self.erase_check.set([x, y, width, BOX]);
                crate::widgets::target([x, y, width, BOX]);
                let hover = (x..x + width).contains(&cursor.0) && (y..y + BOX).contains(&cursor.1);
                let sprite = match (*erase_cache, hover) {
                    (true, true) => "gui/sprites/widget/checkbox_selected_highlighted",
                    (true, false) => "gui/sprites/widget/checkbox_selected",
                    (false, true) => "gui/sprites/widget/checkbox_highlighted",
                    (false, false) => "gui/sprites/widget/checkbox",
                };
                batch.sprite_scaled(atlas, sprite, x, y, BOX, BOX, u32::MAX);
                batch.text(
                    atlas,
                    &label,
                    x + BOX + 4.0,
                    y + 4.0,
                    rgba(224, 224, 224, 255),
                    true,
                );
            }
            Mode::Optimize { world } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                self.draw_optimize(atlas, batch, w, h, &world.name);
            }
            Mode::ConfirmCreation { .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let message = lang::get_or(
                    "selectWorld.warning.experimental.question",
                    "These settings are experimental and could one day stop working. Do you wish to proceed?",
                );
                let lines = wrapped(atlas, &message, w - 50.0);
                self.message_lines.set(lines.len());
                let top = confirm_top(h, lines.len());
                centered(
                    atlas,
                    batch,
                    &lang::get_or(
                        "selectWorld.warning.experimental.title",
                        "Warning! These settings are using experimental features",
                    ),
                    top,
                    u32::MAX,
                );
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, top + 17.0 + i as f32 * 9.0, u32::MAX);
                }
            }
            Mode::GraphicsApi(prompt) => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                self.draw_graphics_api(atlas, batch, (w, h), prompt)
            }
            Mode::LowDiskSpace { .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let lines = self.low_disk_lines(atlas, w);
                self.message_lines.set(lines.len());
                let top = confirm_top(h, lines.len());
                // ChatFormatting.RED.
                centered(
                    atlas,
                    batch,
                    &lang::get_or(
                        "selectWorld.warning.lowDiskSpace.title",
                        "Warning! Low disk space!",
                    ),
                    top,
                    rgba(255, 85, 85, 255),
                );
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, top + 17.0 + i as f32 * 9.0, u32::MAX);
                }
            }
            Mode::WorldRequest { world, mods } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                self.draw_world_request(atlas, batch, (w, h), world, mods)
            }
            Mode::DatapackFailure { safe_failed, .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                self.draw_datapack_failure(atlas, batch, w, *safe_failed)
            }
            Mode::MissingBiomeRegions { missing, .. } => {
                self.draw_missing_biome_regions(atlas, batch, (w, h), missing, phases)
            }
            Mode::Backup { .. } => {
                self.backup_shown.set(true);
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                centered(
                    atlas,
                    batch,
                    &lang::get_or("selectWorld.waitingForBackup.title", "Creating Backup"),
                    80.0,
                    u32::MAX,
                );
                let dots = ["O o o", "o O o", "o o O", "o O o"]
                    [(self.started.elapsed().as_millis() / 300 % 4) as usize];
                centered(atlas, batch, dots, 120.0, rgba(128, 128, 128, 255));
                let message = lang::get_or(
                    "selectWorld.waitingForBackup.message",
                    "Depending on the size of your world, this may take a while. Please do not close the game or shut off your device.",
                );
                for (i, line) in wrapped(atlas, &message, 360.0).iter().enumerate() {
                    centered(
                        atlas,
                        batch,
                        line,
                        132.0 + i as f32 * 9.0,
                        rgba(170, 170, 170, 255),
                    );
                }
            }
            Mode::Error { message, alert, .. } => {
                let saves_folder = matches!(alert, Some(Alert::SavesFolder));
                if saves_folder {
                    let (top, bottom) = (rgba(64, 32, 32, 255), rgba(80, 16, 16, 255));
                    batch.fill_gradient(atlas, (0.0, 0.0, w, h), top, bottom);
                } else {
                    crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                }
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let lines = self.error_lines(atlas, w, message);
                self.message_lines.set(lines.len());
                // AlertScreen: the title at 70, the text at 90; ErrorScreen: at 90 and 110.
                let (top, text_top, key, fallback, color) = if let Some(alert) = alert {
                    let (key, fallback, color) = match alert {
                        Alert::Incompatible => (
                            "selectWorld.incompatible.title",
                            "Incompatible version",
                            rgba(255, 0, 0, 255),
                        ),
                        Alert::Recreate => (
                            "selectWorld.recreate.error.title",
                            "An error occurred!",
                            u32::MAX,
                        ),
                        Alert::Symlink => (
                            "symlink_warning.title.world",
                            "The world folder contains links",
                            u32::MAX,
                        ),
                        Alert::SavesFolder => (
                            "selectWorld.unable_to_load",
                            "Unable to load worlds",
                            u32::MAX,
                        ),
                    };
                    let top = if saves_folder { 90.0 } else { 70.0 };
                    (top, top + 20.0, key, fallback, color)
                } else {
                    let top = confirm_top(h, lines.len());
                    (
                        top,
                        top + 17.0,
                        "selectWorld.access_failure",
                        "Failed to access world",
                        u32::MAX,
                    )
                };
                centered(atlas, batch, &lang::get_or(key, fallback), top, color);
                for (i, line) in lines.iter().enumerate() {
                    centered(atlas, batch, line, text_top + i as f32 * 9.0, u32::MAX);
                }
            }
            Mode::MissingMods { missing, .. } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                self.draw_missing_mods(atlas, batch, (w, h), missing)
            }
            Mode::MultiplayerWarning { check } => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let (message, box_w, lines) = self.warning_lines(atlas, w);
                self.message_lines.set(lines.len());
                let top = warning_top(h, lines.len());
                let header = Text::translate("multiplayerWarning.header", &[]).bold();
                batch.text_styled(
                    atlas,
                    &header,
                    (w / 2.0).floor() - (atlas.font.width_text(&header) / 2.0).floor(),
                    top,
                    u32::MAX,
                    true,
                );
                let box_x = ((w - box_w) / 2.0).floor();
                let box_y = top + 29.0;
                let box_h = lines.len() as f32 * 9.0 + 8.0;
                // WarningScreen's FittingMultiLineTextWidget narrates the
                // message; the title's StringWidget isn't active.
                crate::widgets::narratable(|| {
                    crate::widgets::Narratable::text(message.clone(), [box_x, box_y, box_w, box_h])
                });
                crate::ui::nine_slice(
                    batch,
                    atlas,
                    "gui/sprites/widget/text_field",
                    box_x,
                    box_y,
                    box_w,
                    box_h,
                    u32::MAX,
                );
                for (i, line) in lines.iter().enumerate() {
                    batch.text(
                        atlas,
                        line,
                        box_x + 4.0,
                        box_y + 4.0 + i as f32 * 9.0,
                        u32::MAX,
                        true,
                    );
                }
                // Checkbox: the box, its label right of it (as the dialogs draw theirs).
                let label =
                    lang::get_or("multiplayerWarning.check", "Do not show this screen again");
                let width = BOX + 4.0 + HudBatch::text_width(atlas, &label).ceil();
                let x = (w / 2.0).floor() - (width / 2.0).floor();
                let y = top + 57.0 + lines.len() as f32 * 9.0;
                self.warning_check.set([x, y, width, BOX]);
                crate::widgets::target([x, y, width, BOX]);
                let hover = (x..x + width).contains(&cursor.0) && (y..y + BOX).contains(&cursor.1);
                crate::widgets::narratable(|| {
                    crate::widgets::Narratable::checkbox(
                        label.clone(),
                        *check,
                        [x, y, width, BOX],
                        true,
                    )
                    .hovered(hover)
                });
                let sprite = match (*check, hover) {
                    (true, true) => "gui/sprites/widget/checkbox_selected_highlighted",
                    (true, false) => "gui/sprites/widget/checkbox_selected",
                    (false, true) => "gui/sprites/widget/checkbox_highlighted",
                    (false, false) => "gui/sprites/widget/checkbox",
                };
                batch.sprite_scaled(atlas, sprite, x, y, BOX, BOX, u32::MAX);
                batch.text(
                    atlas,
                    &label,
                    x + BOX + 4.0,
                    y + 4.0,
                    rgba(224, 224, 224, 255),
                    true,
                );
            }
            Mode::Onboarding(_) => {
                fade_from = Some(self.draw_onboarding(atlas, batch, w, h, phases))
            }
            Mode::BanNotice(notice) => {
                crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
                phases(crate::screen_draw::RenderPhase::Background, batch);
                let layout = self.ban_layout(atlas, w, h, notice);
                for (line, x, y) in &layout.lines {
                    batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
                }
            }
            Mode::Multiplayer(screen) => {
                row_tooltip = screen.draw(
                    atlas,
                    batch,
                    &mut self.caret.borrow_mut(),
                    self.started,
                    cursor,
                    hide_server_address,
                    phases,
                    decorate_server_row,
                );
            }
            Mode::Realms(screen) => screen.draw(
                batch,
                atlas,
                &mut self.caret.borrow_mut(),
                self.started,
                cursor,
                w,
                h,
                self.focused_button.is_none(),
                phases,
            ),
        }
        // The hovered button's `Tooltip`, drawn once the widgets are.
        let mut button_tooltip = None;
        for b in self.buttons(w, h) {
            crate::widgets::record_with_id(
                b.agent_id,
                &b.label,
                [b.x, b.y, b.w, 20.0],
                b.enabled,
                crate::widgets::Kind::Button,
            );
            // Realms' icon buttons have no label to record.
            if b.enabled && b.label.trim().is_empty() {
                crate::widgets::target([b.x, b.y, b.w, 20.0]);
            }
            if let Some(action) = b.action.filter(|_| !self.preparing) {
                crate::widgets::declare_action(action, [b.x, b.y, b.w, 20.0], b.enabled);
            }
            let inside =
                cursor.0 >= b.x && cursor.0 < b.x + b.w && cursor.1 >= b.y && cursor.1 < b.y + 20.0;
            crate::widgets::narratable(|| self.button_narration(&b).hovered(inside));
            crate::widgets::widget_cursor(inside, b.enabled);
            if inside && let Some(key) = self.button_tooltip(b.id) {
                button_tooltip = Some((key, [b.x, b.y, b.w, 20.0]));
            }
            let is_focused = self.focused_button == Some(b.id);
            let hover = b.enabled && (inside || is_focused);
            let sprite = if !b.enabled {
                "gui/sprites/widget/button_disabled"
            } else if hover {
                "gui/sprites/widget/button_highlighted"
            } else {
                "gui/sprites/widget/button"
            };
            // `Button.extractContents`: `blitSprite` with the sprite's own `gui.scaling`, so
            // a pack's button of another size (a 20x20 nine-slice) draws as it does on the
            // other screens.
            crate::ui::nine_slice(batch, atlas, sprite, b.x, b.y, b.w, 20.0, u32::MAX);
            let color = if b.enabled {
                u32::MAX
            } else {
                rgba(160, 160, 160, 255)
            };
            if let Some((icon, size)) = b.icon {
                // CenteredIcon divides the button and sprite sizes separately:
                // a 15px icon in a 20px button starts at 10 - 7 = 3, not 2.
                batch.sprite_scaled(
                    atlas,
                    &format!("gui/sprites/{icon}"),
                    b.x + (b.w / 2.0).floor() - (size / 2.0).floor(),
                    b.y + 10.0 - (size / 2.0).floor(),
                    size,
                    size,
                    u32::MAX,
                );
                continue;
            }
            b.draw_label(batch, atlas, color);
            if let Some((icon, size)) = b.trailing {
                // TextAndIcon: `x + width - spriteWidth - 2`, centred in the height.
                batch.sprite_scaled(
                    atlas,
                    &format!("gui/sprites/{icon}"),
                    b.x + b.w - size - 2.0,
                    b.y + 10.0 - (size / 2.0).floor(),
                    size,
                    size,
                    u32::MAX,
                );
            }
        }
        // RealmsHeader's notification badges sit on their buttons, so they draw after.
        if let Mode::Realms(screen) = &self.mode {
            screen.draw_header_badges(atlas, batch, w);
        }
        if let Some(from) = fade_from {
            self.draw_onboarding_logo(atlas, batch, w, from);
        }
        phases(crate::screen_draw::RenderPhase::Foreground, batch);
        if let Mode::Create {
            name,
            creative,
            options,
            ..
        } = &self.mode
        {
            self.create_tooltip(atlas, batch, cursor, name, *creative, options);
        }
        if let Mode::Select { worlds, selected } = &self.mode {
            self.select_tooltip(
                atlas,
                batch,
                cursor,
                (w, h),
                hovered_world_icon,
                selected.and_then(|i| worlds.get(i)),
            );
        }
        if let Mode::Multiplayer(screen) = &self.mode {
            screen.draw_tooltip(atlas, batch, cursor, row_tooltip);
        }
        if let Mode::Realms(screen) = &self.mode {
            screen.draw_tooltip(atlas, batch, cursor, (w, h));
        }
        // WidgetTooltipHolder.refreshTooltipForNextRenderPass: beside the
        // pointer and kept by its button (`MenuTooltipPositioner`), split at
        // `Tooltip`'s 170. It comes after the onboarding fade: vanilla fades
        // the widgets, not the tooltip.
        if let Some((key, rect)) = button_tooltip {
            let lines = atlas.font.split(&Text::translate(key, &[]), 170.0);
            crate::ui::tooltip_menu(batch, atlas, &lines, cursor, rect);
        }
        if let Some(toast) = &self.toast {
            toast.draw(atlas, batch, 0.0);
        }
    }
}
