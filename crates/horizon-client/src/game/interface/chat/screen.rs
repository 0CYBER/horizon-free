// Chat screen clicks, link confirmation prompt, HUD/screen rendering, and hover tooltips.

impl Game<'_> {
    pub(super) fn chat_click(&mut self) {
        let cursor = self.cursor.input();
        let height = self.renderer.as_ref().map_or(720.0, |r| {
            HudBatch::new(
                [r.config.width, r.config.height],
                self.settings.gui_scale_inputs(),
            )
            .height
        });
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if self.ui.in_bed_chat && self.sleeping.is_some() {
            let width = self.renderer.as_ref().map_or(1280.0, |r| {
                HudBatch::new(
                    [r.config.width, r.config.height],
                    self.settings.gui_scale_inputs(),
                )
                .width
            });
            let (x, y, w, h) = self
                .built_chat(width, height)
                .map_or_else(|| Self::leave_bed_button(width, height), |l| l.leave_bed);
            if horizon_client::screen_draw::inside((cursor.0 as i32, cursor.1 as i32), x, y, w, h) {
                self.wake_up(false, true);
                return;
            }
        }
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            if screen.click(&m, &c, cursor.0 as f64, cursor.1 as f64) {
                self.notify_chat_suggestion_completion();
                return;
            }
        } else {
            return;
        }
        let style = self
            .ui
            .chat
            .style_at(
                &self.gui.atlas.font,
                height as i32,
                cursor.0 as f64,
                cursor.1 as f64,
            )
            .or_else(|| {
                self.ui.chat.queue_style_at(
                    &self.gui.atlas.font,
                    height as i32,
                    cursor.0 as f64,
                    cursor.1 as f64,
                )
            });
        // PvP & HUD's copy on click: a message where the click has nothing else to do.
        if self.pvp_chat().copy
            && !self.has_shift_down()
            && style.as_ref().is_none_or(|s| s.click.is_none())
            && let Some(message) =
                self.ui
                    .chat
                    .message_at(height as i32, cursor.0 as f64, cursor.1 as f64)
        {
            use horizon_client::clipboard::Clipboard;
            self.clipboard.set(message);
            let copied =
                Text::translate_with_fallback("horizon.chat.copied", "Message copied", &[]);
            self.titles.set_overlay(copied, false);
            return;
        }
        let Some(style) = style else {
            return;
        };
        // ChatScreen.handleComponentClicked: with Shift held only an
        // insertion acts, else only the click event.
        if self.has_shift_down() {
            if let Some(insertion) = style.insertion
                && let Some(screen) = self.ui.chat_screen.as_mut()
            {
                screen.type_text(&m, &c, &insertion);
            }
            return;
        }
        match style.click {
            Some(ClickEvent::CopyToClipboard(value)) => {
                use horizon_client::clipboard::Clipboard;
                self.clipboard.set(&value);
            }
            Some(ClickEvent::OpenFile(path)) => {
                super::packs::open_folder(std::path::Path::new(&path));
            }
            Some(ClickEvent::OpenUrl(url)) => self.click_url(url),
            Some(ClickEvent::SuggestCommand(command)) => {
                if let Some(screen) = self.ui.chat_screen.as_mut() {
                    screen.suggest_command(&m, &c, &command);
                }
            }
            Some(ClickEvent::RunCommand(command)) => self.click_command(&command),
            Some(ClickEvent::Profiler(command)) => {
                if let Some(args) = command
                    .strip_prefix('/')
                    .and_then(super::profile_capture::profiler_args)
                {
                    self.profiler_chat(args);
                }
            }
            // Screen.defaultHandleGameClickEvent: the dialog opens over the
            // screen, and closes back to it.
            Some(ClickEvent::ShowDialog(dialog)) => self.show_dialog_ref(&dialog),
            // Screen.defaultHandleGameClickEvent: custom actions retain chat.
            // ChatScreen.handleComponentClicked: the queue row's internal id
            // shows the next held-back message; other custom ids go on.
            Some(ClickEvent::Custom { id, .. }) if id == QUEUE_EXPAND_ID => {
                self.accept_next_delayed_message();
            }
            Some(ClickEvent::Custom { id, payload }) => {
                if let Some(remote) = &self.remote {
                    remote
                        .session
                        .send_custom_click(&id, payload.map(std::sync::Arc::unwrap_or_clone));
                }
            }
            // Screen.defaultHandleClickEvent: a page link means nothing in chat.
            Some(ClickEvent::ChangePage(_)) | None => {}
        }
    }
    /// `Screen.clickUrlAction`: nothing with Web Links off, else the link
    /// opens, after the confirmation unless Prompt on Links is off.
    pub(super) fn click_url(&mut self, url: String) {
        if !self.settings.chat_links {
            return;
        }
        if self.settings.chat_links_prompt {
            self.open_screen_overlay("link_prompt", |game| {
                game.keys.clear();
                game.link_prompt = Some(url);
            });
        } else {
            super::packs::open_uri(&url);
        }
    }
    /// `ConfirmLinkScreen` (untrusted): the link and its warning over the
    /// chat, answered yes to open it.
    fn link_prompt_layout(
        &self,
        url: &str,
        size: (f32, f32),
    ) -> horizon_client::confirm_screen::Choice {
        let warning = Text::translate("chat.link.warning", &[]).with_color(0xFF_CCCC);
        let message = Text::literal(url)
            .append(Text::literal("\n"))
            .append(warning);
        // ConfirmLinkScreen.addButtons: yes, copy and no, 100 wide each.
        horizon_client::confirm_screen::Choice::new(
            &self.gui.atlas.font,
            size,
            &Text::translate("chat.link.confirm", &[]),
            &message,
            3,
            100.0,
        )
    }
    pub(super) fn draw_link_prompt(&self, batch: &mut HudBatch) {
        let Some(url) = &self.link_prompt else {
            return;
        };
        horizon_client::widgets::cover_frame();
        // ConfirmLinkScreen: the question, the link and its warning.
        horizon_client::widgets::begin_screen(|| {
            super::screen_info::confirm(
                "chat/confirm_link",
                &super::screen_info::tr("chat.link.confirm", &[]),
                &horizon_client::widgets::join_for_narration(&[
                    url,
                    &super::screen_info::tr("chat.link.warning", &[]),
                ]),
            )
        });
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        horizon_client::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, self.player.is_some());
        let labels = [
            Text::translate("gui.yes", &[]),
            Text::translate("chat.copy", &[]),
            Text::translate("gui.no", &[]),
        ];
        let mut layout = self.link_prompt_layout(url, (w, h));
        layout.declare_no(2);
        layout.draw(batch, atlas, self.cursor.pixel(), &labels);
    }
    /// The prompt's answer: the link opens on yes; either way the screen underneath is back.
    pub(super) fn answer_link_prompt(&mut self, yes: bool) {
        if let Some(url) = self.link_prompt.take()
            && yes
        {
            super::packs::open_uri(&url);
        }
        if self.screen == Screen::Playing && !self.screen_over_playing() && self.player.is_some() {
            self.capture(true);
        }
    }
    pub(super) fn link_prompt_click(&mut self) {
        let Some(url) = self.link_prompt.clone() else {
            return;
        };
        let pressed = self
            .link_prompt_layout(&url, self.gui_size())
            .pressed_at(self.cursor.input());
        if let Some(button) = pressed {
            self.audio.play_button_click();
            if button == LINK_COPY {
                // ConfirmLinkScreen.copyToClipboard, then the callback's no.
                use horizon_client::clipboard::Clipboard;
                self.clipboard.set(&url);
            }
            self.answer_link_prompt(button == LINK_YES);
        }
    }
    /// `Screen.clickCommandAction`: run a clicked command as the player
    /// without adding it to the chat history. A client mod's command goes
    /// first, as `ClientPacketListener.sendUnattendedCommand` lets client
    /// commands take it.
    pub(super) fn click_command(&mut self, command: &str) {
        let command = command.strip_prefix('/').unwrap_or(command);
        if self.client_mod_command(command) {
            return;
        }
        if self.remote.is_some() {
            self.send_unattended_command(command);
        } else {
            self.run_command(command);
        }
    }
    /// PvP & HUD's chat search on or off. The box holds the query: what was typed is put aside
    /// when the search starts and comes back when it stops.
    fn toggle_chat_search(&mut self) {
        let typed = self.ui.chat_screen.as_ref().map(|s| s.value().to_owned());
        let next = if self.pvp.chat_search {
            std::mem::take(&mut self.pvp.chat_search_aside)
        } else {
            self.pvp.chat_search_aside = typed.unwrap_or_default();
            String::new()
        };
        self.pvp.chat_search = !self.pvp.chat_search;
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.suggest_command(&m, &c, &next);
        }
    }
    /// Whether a mod peeks the chat (`set_chat_peek`).
    pub(super) fn chat_peeked(&self) -> bool {
        self.ui
            .chat_peek
            .iter()
            .any(|owner| owner.is_empty() || mod_api::__private::mod_enabled(owner))
    }
    /// The chat laid out as focused: its screen is open, or a mod peeks it.
    pub(super) fn chat_focused(&self) -> bool {
        self.screen == Screen::Chat || self.chat_peeked()
    }
    /// The chat's scroll, for a client mod's write.
    pub(super) fn set_chat_scroll(&mut self, lines: u32) -> Result<(), mod_api::ChatViewError> {
        if self.player.is_none() {
            return Err(mod_api::ChatViewError::NotInWorld);
        }
        self.ui.chat.set_scroll(lines);
        Ok(())
    }
    /// Leaving a world: every peek switch goes off.
    pub(super) fn end_chat_peek(&mut self) {
        self.ui.chat_peek.clear();
        self.ui.chat.reset_scroll();
    }
    /// The calling mod's peek switch.
    pub(super) fn set_chat_peek(&mut self, peek: bool) -> Result<(), mod_api::ChatViewError> {
        if self.player.is_none() {
            return Err(mod_api::ChatViewError::NotInWorld);
        }
        let owner = mod_api::content::crash::current_native_mod().unwrap_or("");
        let was = self.chat_peeked();
        if peek {
            self.ui.chat_peek.insert(owner);
        } else {
            self.ui.chat_peek.remove(owner);
        }
        if was && !self.chat_focused() {
            self.ui.chat.reset_scroll();
        }
        Ok(())
    }
    /// Chat lines over the HUD (focused while the chat screen is open).
    pub(super) fn draw_chat(&mut self, batch: &mut HudBatch) {
        let focused = self.screen == Screen::Chat;
        let peek = self.chat_peeked();
        let options = self.pvp_chat();
        // Through `pvp_chat()` (a mod point), so a replacement's timestamps/compact apply too.
        self.ui.chat.set_qol(
            &self.gui.atlas,
            ChatQol {
                timestamps: options.timestamps,
                compact: options.compact,
            },
        );
        // A search ends with its option; a chat closed some other way ends it in keep_chat_draft.
        if self.pvp.chat_search && self.ui.chat_screen.is_none() {
            // The chat went without closing (leaving the world): nothing to give back.
            self.pvp.chat_search = false;
            self.pvp.chat_search_aside.clear();
        } else if self.pvp.chat_search && !options.search {
            self.toggle_chat_search();
        }
        let query = self
            .ui
            .chat_screen
            .as_ref()
            .filter(|_| focused && self.pvp.chat_search)
            .map(|s| s.value());
        self.ui.chat.set_search(&self.gui.atlas, query);
        self.ui.chat.search_prompt = focused && self.pvp.chat_search;
        // What mods' `client_chat_display` makes of the messages.
        self.apply_chat_display(focused || peek);
        // `ChatComponent`'s queue row: the messages Chat Delay holds back.
        self.ui.chat.queue = self.chat_queue_len();
        if self.ui.hide_gui && !focused {
            return;
        }
        self.ui.chat.smooth = self.settings.extras.chat_animation;
        self.ui.chat.hide_indicator = !self.settings.extras.chat_indicator;
        // The fractional tick makes the smooth chat extra's slide move every
        // frame; vanilla's fade reads it too.
        let now = self.visual_ticks() as f32 + self.clock.fraction() as f32;
        // NeoForge's `CustomizeGuiOverlayEvent.Chat`: a mod may move the chat's bottom-left
        // corner, and the chat is drawn shifted by as much (`Gui.renderChat`'s translate).
        let (width, height) = (batch.width as i32, batch.height as i32);
        let (home_x, home_y) = (0, height - 40);
        let (mut x, mut y) = (home_x, home_y);
        self.native_customize_chat_overlay(width, height, focused, &mut x, &mut y);
        let offset = [(x - home_x) as f32, (y - home_y) as f32];
        self.ui
            .chat
            .draw_at(batch, &self.gui.atlas, now, focused || peek, offset);
    }
    /// `HoverEvent.EntityTooltipInfo.getTooltipLines`: the name when the
    /// event has one, the entity type and the UUID.
    fn entity_tooltip_lines(entity: &serde_json::Value) -> Vec<(Text, u32)> {
        let mut lines = Vec::new();
        if let Some(name) = entity.get("name") {
            let name = horizon_client::component::to_text(name, &mut |s| Text::literal(s));
            lines.push((name, u32::MAX));
        }
        let id = entity
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let kind = Text::translate(&format!("entity.{}", id.replace(':', ".")), &[]);
        lines.push((
            Text::translate("gui.entity_tooltip.type", &[kind]),
            u32::MAX,
        ));
        if let Some(uuid) = entity.get("uuid").and_then(Self::hover_event_entity_uuid) {
            lines.push((Text::literal(uuid), u32::MAX));
        }
        lines
    }
    /// The UUID of a ShowEntity event: its string, or the int array
    /// `UUIDUtil.CODEC` writes (most significant word first).
    fn hover_event_entity_uuid(v: &serde_json::Value) -> Option<String> {
        if let Some(s) = v.as_str() {
            return Some(s.to_owned());
        }
        let words = v.as_array().filter(|w| w.len() == 4)?;
        let mut bits = 0u128;
        for w in words {
            bits = (bits << 32) | u128::from(w.as_i64()? as u32);
        }
        Some(horizon_protocol::crypto::uuid_string(bits))
    }
    /// The open chat's links, its row of held-back messages and, with copy on click, its
    /// messages are focus targets, named by their text: the chat box registers, so a controller
    /// has no crosshair here to press them with (`Chat::press_targets`). Rows, as the
    /// suggestions are: text has no highlighted sprite, and a focused row gets the outline.
    /// One whose middle Leave Bed, the suggestions or the box cover is none: a press there is
    /// theirs (`chat_click`). One only partly under them stays, pressed at its middle.
    fn register_chat_log_targets(&self, height: i32) {
        use horizon_client::widgets::{self, Kind};
        let font = &self.gui.atlas.font;
        let copy = self.pvp_chat().copy;
        let leave_bed = self.leave_bed_rect();
        let screen = self.ui.chat_screen.as_ref();
        for target in self.ui.chat.press_targets(font, height, copy) {
            let [x, y, w, h] = target.rect;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            let bed = leave_bed.is_some_and(|[bx, by, bw, bh]| {
                (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y)
            });
            if bed || screen.is_some_and(|s| s.takes_click(x.into(), y.into())) {
                continue;
            }
            widgets::record_as(&target.text, target.rect, true, Kind::Row);
            widgets::target_as(target.rect, Kind::Row);
            widgets::outlined_by(target.rect, target.outline);
        }
    }
    /// The Leave Bed button's bounds while the chat is the sleeper's (`InBedChatScreen`).
    pub(super) fn leave_bed_rect(&self) -> Option<[f32; 4]> {
        if !(self.ui.in_bed_chat && self.sleeping.is_some()) {
            return None;
        }
        let (w, h) = self.gui_size();
        let (x, y, w, h) = self
            .built_chat(w, h)
            .map_or_else(|| Self::leave_bed_button(w, h), |l| l.leave_bed);
        Some([x as f32, y as f32, w as f32, h as f32])
    }
    pub(super) fn draw_chat_screen(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        // A change no key was pressed after (a click, a paste, the chat opening
        // on a draft) reaches mods by the next frame.
        self.ask_chat_suggestions();
        self.ask_command_suggestions();
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let chat = self.gui_layer("minecraft:chat", batch, |g, batch| g.draw_chat(batch));
        // The mod layers above the chat, under the screen's own widgets.
        self.end_hud_layers(batch);
        // A mod that hid the chat's layer hid its links with it.
        if chat.is_some() {
            self.register_chat_log_targets(batch.height as i32);
        }
        let Some(mut screen) = self.ui.chat_screen.take() else {
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            return;
        };
        // ChatScreen.updateNarrationState: the restricted prompt is
        // `displayMode.showRestrictedPrompt`, the abilities' restrictions.
        let in_bed = self.ui.in_bed_chat && self.sleeping.is_some();
        horizon_client::widgets::begin_screen(|| {
            super::screen_info::chat(
                in_bed,
                screen.value(),
                screen.abilities.any_restriction(),
                &super::screen_info::tr,
            )
        });
        // The build made the box at this size (`ChatScreen.resize`).
        let m = Measure(&self.gui.atlas.font);
        // Options.getBackgroundColor(Integer.MIN_VALUE).
        let background = if self.settings.file.bool("backgroundForChatOnly") {
            i32::MIN
        } else {
            self.settings.text_background(0.0) as i32
        };
        let mouse = self.cursor.pixel_i32();
        let blink = self
            .ui
            .chat_opened
            .map_or(0, |t| t.elapsed().as_millis() as u64);
        let draws = screen.draw(&m, mouse, blink, background);
        self.ui.chat_screen = Some(screen);
        let tooltip = horizon_client::screen_draw::paint(batch, &self.gui.atlas, &draws);
        if in_bed {
            let (w, h) = (batch.width, batch.height);
            let rect = self
                .built_chat(w, h)
                .map_or_else(|| Self::leave_bed_button(w, h), |l| l.leave_bed);
            let button = Self::leave_bed_draws(&m, mouse, rect);
            let _ = horizon_client::screen_draw::paint(batch, &self.gui.atlas, &button);
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        horizon_client::screen_draw::paint_tooltip(batch, &self.gui.atlas, &draws, tooltip);
        // The hovered message part's tooltip (`renderComponentHoverEffect`),
        // or the text of the message tag under the cursor.
        let height = batch.height as i32;
        let (cx, cy) = (f64::from(cursor.0), f64::from(cursor.1));
        // handleTagIcon: the chat-modified icons over the cursor or its message.
        let (tag_tooltip, tag_icons) =
            self.ui
                .chat
                .focused_tags(&self.gui.atlas.font, height, cx, cy);
        horizon_client::hud_layout::paint(batch, &self.gui.atlas, &tag_icons);
        let style = self
            .ui
            .chat
            .style_at(&self.gui.atlas.font, height, cx, cy)
            .or_else(|| {
                self.ui
                    .chat
                    .queue_style_at(&self.gui.atlas.font, height, cx, cy)
            });
        if let Some(style) = style {
            // ActiveTextCollector.ClickableStyleFinder: a click event, or an
            // insertion while Shift is held (ChatScreen.includeInsertions).
            if style.click.is_some() || (style.insertion.is_some() && self.has_shift_down()) {
                horizon_client::widgets::request_cursor(
                    horizon_client::widgets::Cursor::PointingHand,
                );
            }
            self.component_hover_effect(batch, &style, cursor);
        } else if let Some(tag) = &tag_tooltip {
            // The message tag's text, split at 210.
            let lines = self.wrapped_rows(tag, 210);
            self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1);
        }
    }
    /// `GuiGraphicsExtractor.componentHoverEffect`: the hover of the text component under the
    /// cursor at `at`, as the chat, a book and a dialog draw it. `component_hover` is asked
    /// first and may cancel it. Then a text hover is split at half the screen's width (at
    /// least 200), an item hover draws its stack's tooltip, and an entity hover its name, type
    /// and UUID while advanced tooltips are on.
    pub(super) fn component_hover_effect(
        &mut self,
        batch: &mut HudBatch,
        style: &horizon_client::text::Style,
        at: (f32, f32),
    ) {
        if self.component_hover_canceled(batch, style, at) {
            return;
        }
        if let Some(hover) = &style.hover {
            let wrap = (batch.width as i32 / 2).max(200);
            let lines = self.wrapped_rows(hover, wrap);
            self.draw_tooltip_lines(batch, &lines, at.0, at.1);
        } else if let Some(stack) = style
            .hover_item
            .as_deref()
            .and_then(horizon_client::item_data::stack_from_hover)
            .filter(|s| self.items().get(&s.item).is_some())
        {
            self.draw_unsplit_stack_tooltip(batch, &stack, at.0, at.1);
        } else if let Some(entity) = style
            .hover_entity
            .as_deref()
            .filter(|_| self.settings.file.bool("advancedItemTooltips"))
        {
            // A ShowEntity tooltip only with advanced tooltips on.
            let lines = Self::entity_tooltip_lines(entity);
            self.draw_tooltip_lines(batch, &lines, at.0, at.1);
        }
    }
    /// `component_hover`, only while a mod listens: true when a mod cancelled the hover.
    fn component_hover_canceled(
        &self,
        batch: &mut HudBatch,
        style: &horizon_client::text::Style,
        at: (f32, f32),
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ComponentHover) {
            return false;
        }
        let Some(hover) = horizon_client_lib::api_text::style_hover(style) else {
            return false;
        };
        let mut cancel = false;
        let mut draw = super::host::draw::GameDrawContext::new(self, batch);
        self.native_component_hover(mod_api::__private::ComponentHoverCall {
            draw: &mut draw,
            hover: &hover,
            x: at.0 as i32,
            y: at.1 as i32,
            cancel: &mut cancel,
        });
        cancel
    }
    /// `Font.split`: a tooltip text wrapped at `width`, one white row per line.
    pub(super) fn wrapped_rows(&self, text: &Text, width: i32) -> Vec<(Text, u32)> {
        let split = self
            .gui
            .atlas
            .font
            .split(&text.resolve_legacy(), width as f32);
        split.into_iter().map(|row| (row, u32::MAX)).collect()
    }
    /// Command suggestions include the world's currently named random sequences.
    pub(super) fn suggestion_registries(&mut self) -> &mut Registries {
        self.ui.registries.random_sequences = self.rand_sequences.ids();
        &mut self.ui.registries
    }
}

/// `ConfirmLinkScreen`'s buttons, left to right: yes, copy, no.
const LINK_YES: usize = 0;
const LINK_COPY: usize = 1;
