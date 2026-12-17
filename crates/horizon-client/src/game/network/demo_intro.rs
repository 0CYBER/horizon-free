//! A demo server's game event (`ClientboundGameEventPacket.DEMO_EVENT`, event 5):
//! `ClientPacketListener.handleGameEvent` opens the demo intro popup
//! (`openDemoIntroScreen`) for parameter 0, and adds a help line to chat for
//! 101 to 104. A vanilla server sends them from `DemoMode` (`--demo`); a
//! plugin can send parameter 0 to anyone. Horizon has no demo mode of its own,
//! so only a server's client sees these.
use super::{Game, Screen, lan_screen::POPUP_BUTTON, lan_screen::Popup};
use horizon_client::{hud::HudBatch, text::Text, ui};

/// `CommonLinks.BUY_MINECRAFT_JAVA`: the intro's "Purchase Now!" link.
const BUY_MINECRAFT_JAVA: &str = "https://aka.ms/BuyMinecraftJava";

/// The help line a DEMO_EVENT parameter adds to chat: its translation key and
/// the key mappings whose bound keys fill it in, in order
/// (`ClientPacketListener.handleGameEvent`). 0 opens the intro instead; any
/// other parameter does nothing.
fn demo_help(param: f32) -> Option<(&'static str, &'static [&'static str])> {
    if param == 101.0 {
        Some((
            "demo.help.movement",
            &["key.forward", "key.left", "key.back", "key.right"],
        ))
    } else if param == 102.0 {
        Some(("demo.help.jump", &["key.jump"]))
    } else if param == 103.0 {
        Some(("demo.help.inventory", &["key.inventory"]))
    } else if param == 104.0 {
        Some(("demo.day.6", &["key.screenshot"]))
    } else {
        None
    }
}

impl Game<'_> {
    /// `ClientPacketListener.handleGameEvent`'s DEMO_EVENT: parameter 0 opens
    /// the intro, 101 to 104 add their help line with the player's own key
    /// bindings as a client system message, which the narrator queues.
    pub(super) fn demo_event(&mut self, param: f32) {
        if param == 0.0 {
            self.open_demo_intro();
            return;
        }
        let Some((key, mappings)) = demo_help(param) else {
            return;
        };
        let args: Vec<Text> = mappings.iter().map(|m| self.key_text(m)).collect();
        let message = Text::translate(key, &args);
        self.chat_line(message.clone());
        self.say_system_queued(&message);
    }

    /// `ClientPacketListener.openDemoIntroScreen`: the popup over the world.
    fn open_demo_intro(&mut self) {
        self.set_screen(Screen::DemoIntro);
        self.capture(false);
    }

    /// The intro's title and its two messages: the movement, mouse, jump and
    /// inventory lines joined (`CommonComponents.joinLines`), then the
    /// five days' note.
    fn demo_intro_texts(&self) -> (Text, [Text; 2]) {
        let keys =
            |names: &[&str]| -> Vec<Text> { names.iter().map(|m| self.key_text(m)).collect() };
        let lines = [
            Text::translate(
                "demo.help.movementShort",
                &keys(&["key.forward", "key.left", "key.back", "key.right"]),
            ),
            Text::translate("demo.help.movementMouse", &[]),
            Text::translate("demo.help.jump", &keys(&["key.jump"])),
            Text::translate("demo.help.inventory", &keys(&["key.inventory"])),
        ];
        let mut joined = Text::empty();
        for (i, line) in lines.into_iter().enumerate() {
            if i > 0 {
                joined = joined.append(Text::literal("\n"));
            }
            joined = joined.append(line);
        }
        (
            Text::translate("demo.help.title", &[]),
            [joined, Text::translate("demo.help.fullWrapped", &[])],
        )
    }

    /// `PopupScreen.init` for the intro: the bold title, its messages and
    /// `buildButtonRow`'s two buttons, centred.
    fn demo_intro_layout(&self, size: (f32, f32)) -> Popup {
        let (title, messages) = self.demo_intro_texts();
        Popup::new(&self.gui.atlas.font, &title.bold(), &messages, size)
    }

    /// The intro popup (`PopupScreen` with no screen behind it): the world's
    /// blurred menu background, the `popup/background` panel, the text and
    /// "Purchase Now!" / "Continue Playing!".
    pub(super) fn draw_demo_intro(&mut self, batch: &mut HudBatch) {
        horizon_client::widgets::begin_screen(|| {
            let (title, [first, second]) = self.demo_intro_texts();
            super::screen_info::popup(
                "demo_intro",
                &title.plain(),
                &[&first.plain(), &second.plain()],
            )
        });
        let (w, h) = (batch.width, batch.height);
        let popup = self.demo_intro_layout((w, h));
        let atlas = &self.gui.atlas;
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, true);
        let (fx, fy, fw, fh) = popup.frame;
        ui::nine_slice(
            batch,
            atlas,
            "gui/sprites/popup/background",
            fx,
            fy,
            fw,
            fh,
            u32::MAX,
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let atlas = &self.gui.atlas;
        for (line, x, y) in &popup.lines {
            batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
        }
        for ((x, y), key) in popup
            .buttons
            .into_iter()
            .zip(["demo.help.buy", "demo.help.later"])
        {
            let hover = ui::hovered(self.cursor.pixel(), x, y, POPUP_BUTTON, 20.0);
            ui::button(
                batch,
                atlas,
                x,
                y,
                POPUP_BUTTON,
                20.0,
                &Text::translate(key, &[]),
                true,
                hover,
            );
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
    }

    /// A click on the intro: "Purchase Now!" asks about the store page
    /// (`ConfirmLinkScreen.confirmLinkNow(null, BUY_MINECRAFT_JAVA)`, back to
    /// the game after), "Continue Playing!" grabs the mouse and closes.
    pub(super) fn demo_intro_click(&mut self) {
        let popup = self.demo_intro_layout(self.gui_size());
        let Some(i) = popup
            .buttons
            .iter()
            .position(|&(x, y)| ui::hovered(self.cursor.input(), x, y, POPUP_BUTTON, 20.0))
        else {
            return;
        };
        self.audio.play_button_click();
        if i == 0 {
            self.confirm_trusted_link(BUY_MINECRAFT_JAVA, Screen::Playing);
        } else {
            self.close_demo_intro();
        }
    }

    /// `PopupScreen.onClose`, from Escape or "Continue Playing!": no screen
    /// behind it, so back to the game with the mouse grabbed.
    pub(super) fn close_demo_intro(&mut self) {
        self.set_screen(Screen::Playing);
        self.capture(true);
    }
}
