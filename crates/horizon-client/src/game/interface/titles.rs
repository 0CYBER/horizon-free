//! Titles, the action bar and the selected item name: the state and layout
//! live in `hud_overlays` (`Titles`, `ToolHighlight`); this feeds and draws them.
use super::Game;
pub(super) use horizon_client::hud_overlays::Titles;
use horizon_client::{
    hud::HudBatch,
    hud_layout,
    hud_overlays::HeldName,
    item_tooltip,
    text::{self, Text},
};

impl Game<'_> {
    /// `ServerPlayer.sendOverlayMessage`: the steady player sees it on this
    /// game's HUD; a server client receives it as a packet.
    pub(super) fn send_overlay_message(&mut self, message: Text) {
        if self.lan_acting.is_some() {
            self.guest_packets
                .push(horizon_protocol::packets::play::Clientbound::SystemChat(
                    horizon_protocol::packets::play::SystemChat {
                        content: horizon_client::lan::data::component_nbt(&message.component()),
                        overlay: true,
                    },
                ));
        } else if self.options.dedicated.is_none() {
            self.titles.set_overlay(message, false);
        }
    }
    /// `Hud.extractOverlayMessage`: the action bar.
    pub(super) fn draw_overlay_message(&self, batch: &mut HudBatch) {
        let (w, h) = (batch.width as i32, batch.height as i32);
        let partial = self.clock.fraction() as f32;
        let background = self.settings.text_background(0.0);
        let font = &self.gui.atlas.font;
        let replaced = self.replaced_overlay_message();
        let titles = replaced.as_ref().unwrap_or(&self.titles);
        let draws = titles.overlay_message(w, h, partial, font, background);
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
    /// `Hud.extractTitle`.
    pub(super) fn draw_title(&self, batch: &mut HudBatch) {
        let (w, h) = (batch.width as i32, batch.height as i32);
        let partial = self.clock.fraction() as f32;
        let background = self.settings.text_background(0.0);
        let font = &self.gui.atlas.font;
        let replaced = self.replaced_title();
        let titles = replaced.as_ref().unwrap_or(&self.titles);
        let draws = titles.title(w, h, partial, font, background);
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
    /// The action bar as `drawn_text` listeners have it drawn, while it shows and one listens.
    fn replaced_overlay_message(&self) -> Option<Titles> {
        let shown = self.titles.overlay_time > 0;
        let message = self.titles.overlay.as_ref().filter(|_| shown)?;
        if !mod_api::__private::listened(mod_api::HookId::DrawnText) {
            return None;
        }
        let mut titles = self.titles.clone();
        titles.overlay = self.replaced_line(mod_api::DrawnTextKind::ActionBar, message);
        Some(titles)
    }
    /// The title and subtitle as `drawn_text` listeners have them drawn, while they show and one
    /// listens.
    fn replaced_title(&self) -> Option<Titles> {
        let shown = self.titles.time > 0;
        let title = self.titles.title.as_ref().filter(|_| shown)?;
        if !mod_api::__private::listened(mod_api::HookId::DrawnText) {
            return None;
        }
        let mut titles = self.titles.clone();
        // `Titles::title` draws the subtitle only under a title, so an emptied title stays.
        let replaced = self.replaced_line(mod_api::DrawnTextKind::Title, title);
        titles.title = Some(replaced.unwrap_or_else(|| Text::literal("")));
        titles.subtitle = self
            .titles
            .subtitle
            .as_ref()
            .and_then(|s| self.replaced_line(mod_api::DrawnTextKind::Subtitle, s));
        Some(titles)
    }
    /// `text` after the `drawn_text` listeners, or `None` when they emptied it: then nothing is
    /// drawn, not even the backdrop.
    fn replaced_line(&self, kind: mod_api::DrawnTextKind, text: &Text) -> Option<Text> {
        let stock = text.resolve_legacy();
        let mut drawn = stock.clone();
        self.drawn_text(kind, &mut drawn);
        // An answer of legacy codes alone draws nothing, so resolve them before asking.
        let drawn = drawn.resolve_legacy();
        (!drawn.is_empty() || stock.is_empty()).then_some(drawn)
    }
    /// `Hud.extractSavingIndicator`, under the screens: the option, then the
    /// fading "Saving world" text.
    pub(super) fn draw_saving_indicator(&self, batch: &mut HudBatch) {
        if !self.settings.autosave_indicator {
            return;
        }
        let draws = self.saving_indicator.draw(
            batch.width as i32,
            batch.height as i32,
            self.clock.fraction() as f32,
            &self.gui.atlas.font,
            Text::literal(self.translate_with_fallback("menu.savingLevel", "Saving world")),
            self.settings.text_background(0.0),
        );
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
    /// The selected stack as `Hud.tick` compares it for the name highlight.
    fn held_name(&self) -> Option<HeldName> {
        let stack = self.inventory.get(self.selected)?.as_ref()?;
        let custom = stack.data().is_some_and(|data| data.custom_name.is_some());
        let default_rarity = self.item_rarity(&stack.item);
        let rarity = item_tooltip::rarity(stack, &default_rarity);
        Some(HeldName {
            item: stack.item.to_string(),
            hover_name: self.styled_stack_name(stack),
            rarity_color: match rarity {
                "uncommon" => text::YELLOW,
                "rare" => text::AQUA,
                "epic" => text::LIGHT_PURPLE,
                _ => text::WHITE,
            },
            custom_name: custom,
        })
    }
    /// The title, action bar and selected-item parts of `Hud.tick`.
    /// `Hud.tick(pause)` runs `tickAutosaveIndicator` always and the rest
    /// only when not paused (`Gui.tick` passes `Minecraft.isPaused`, here
    /// `self.pause`): under a single-player pause screen the title and
    /// tool-highlight timers freeze.
    pub(super) fn tick_hud(&mut self) {
        if !self.pause {
            self.titles.tick();
        }
        self.tick_in_bed_chat();
        // `MinecraftServer.isCurrentlySaving` of single player's server.
        let saving = self
            .integrated
            .as_ref()
            .map_or(self.autosaving, |server| server.is_saving());
        self.saving_indicator.tick(saving);
        if !self.pause {
            let held = self.held_name();
            self.tool_highlight
                .tick(held, f64::from(self.settings.notification_display_time));
            self.tool_highlight.tip = self.highlight_tip();
        }
    }
    /// `IItemExtension.getHighlightTip` of the selected stack, while its name
    /// shows and a part of its item listens.
    fn highlight_tip(&self) -> Option<Text> {
        let last = self.tool_highlight.last.as_ref()?;
        if self.tool_highlight.timer <= 0 {
            return None;
        }
        let stack = self.inventory.get(self.selected)?.as_ref()?;
        if !mod_api::__private::item_listens(mod_api::HookId::HighlightTip, &stack.item) {
            return None;
        }
        let mut name = last.styled();
        self.native_highlight_tip(stack, &mut name);
        Some(name)
    }
    /// `Hud.extractSelectedItemName`.
    pub(super) fn draw_selected_name(&self, batch: &mut HudBatch, can_hurt: bool) {
        let draws = self.tool_highlight.draw(
            batch.width as i32,
            batch.height as i32,
            can_hurt,
            &self.gui.atlas.font,
            self.settings.text_background(0.0),
        );
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::{items::ItemStack, text::Text};

    /// `Hud.tick(pause)`: while paused the title/action-bar and
    /// tool-highlight timers freeze (and a new held item is not picked
    /// up); unpausing carries them on.
    #[test]
    #[ignore = "daily"]
    fn hud_timers_freeze_while_paused() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.inventory[0] = Some(ItemStack::new("minecraft:stick", 1));
            game.selected = 0;
            game.titles.set_overlay(Text::literal("hi"), false);
            game.tick_hud();
            assert_eq!(game.titles.overlay_time, 59);
            assert_eq!(game.tool_highlight.timer, 40);
            game.inventory[0] = Some(ItemStack::new("minecraft:apple", 1));
            game.pause = true;
            game.tick_hud();
            assert_eq!(game.titles.overlay_time, 59, "the action bar freezes");
            assert_eq!(game.tool_highlight.timer, 40);
            assert_eq!(
                game.tool_highlight
                    .last
                    .as_ref()
                    .map(|last| last.item.as_str()),
                Some("minecraft:stick"),
                "the held item is not re-read while paused"
            );
            game.pause = false;
            game.tick_hud();
            assert_eq!(game.titles.overlay_time, 58);
            assert_eq!(
                game.tool_highlight
                    .last
                    .as_ref()
                    .map(|last| last.item.as_str()),
                Some("minecraft:apple")
            );
        });
    }
}
