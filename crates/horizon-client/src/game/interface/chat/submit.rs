//! Chat submission ordering (`ChatScreen.keyPressed`): handle the submitted line
//! while the chat screen is still open, and only afterward close chat (or empty
//! the box for `InBedChatScreen`).

use super::*;

trait ChatSubmitHost {
    type ChatBox;

    fn restore_chat_box(&mut self, chat_box: Self::ChatBox);
    fn handle_input(&mut self, message: &str);
    fn in_bed_chat_active(&self) -> bool;
    fn chat_screen_open(&self) -> bool;
    fn clear_in_bed_chat_box(&mut self);
    fn discard_done_chat_without_closing(&mut self);
    fn close_chat_done(&mut self);
}

fn finish_chat_submit<H: ChatSubmitHost>(host: &mut H, chat_box: H::ChatBox, message: &str) {
    // ChatScreen.keyPressed handles the submitted line while chat is still
    // open, and only then closes it (or empties the box for InBedChatScreen
    // where `closeOnSubmit` is false).
    host.restore_chat_box(chat_box);
    if !message.is_empty() {
        host.handle_input(message);
    }
    if host.in_bed_chat_active() {
        if host.chat_screen_open() {
            host.clear_in_bed_chat_box();
        } else {
            host.discard_done_chat_without_closing();
        }
    } else {
        // `close_chat(ChatExit::Done)` discards any draft and only switches
        // back to `Screen::Playing` while `Screen::Chat` is still open,
        // preserving any screen opened while handling the line.
        host.close_chat_done();
    }
}

impl ChatSubmitHost for Game<'_> {
    type ChatBox = ChatScreen;

    fn restore_chat_box(&mut self, chat_box: ChatScreen) {
        self.ui.chat_screen = Some(chat_box);
    }

    fn handle_input(&mut self, message: &str) {
        self.handle_chat_input(message);
    }

    fn in_bed_chat_active(&self) -> bool {
        self.ui.in_bed_chat && self.sleeping.is_some()
    }

    fn chat_screen_open(&self) -> bool {
        self.screen == Screen::Chat
    }

    fn clear_in_bed_chat_box(&mut self) {
        if let Some(mut screen) = self.ui.chat_screen.take() {
            let m = Measure(&self.gui.atlas.font);
            let c = Commands {
                dispatcher: chat_tree(&self.remote),
                registries: &self.ui.registries,
            };
            screen.suggest_command(&m, &c, "");
            self.ui.chat_screen = Some(screen);
        }
        self.ui.chat.reset_scroll();
    }

    fn discard_done_chat_without_closing(&mut self) {
        self.keep_chat_draft("", ChatExit::Done);
        self.ui.chat_draft_shown = false;
        self.ui.chat_screen = None;
        self.ui.chat.reset_scroll();
    }

    fn close_chat_done(&mut self) {
        self.close_chat(ChatExit::Done);
    }
}

impl Game<'_> {
    pub(super) fn submit_chat_line(&mut self, screen: ChatScreen, message: &str) {
        finish_chat_submit(self, screen, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeChatHost {
        screen: Screen,
        chat_box: Option<String>,
        draft: Option<String>,
        in_bed_chat: bool,
        sleeping: bool,
        scroll_resets: usize,
        woke_up: bool,
        open_on_submit: Option<Screen>,
        events: Vec<String>,
    }

    impl FakeChatHost {
        fn open_chat() -> Self {
            Self {
                screen: Screen::Chat,
                chat_box: None,
                draft: Some("old draft".to_owned()),
                in_bed_chat: false,
                sleeping: false,
                scroll_resets: 0,
                woke_up: false,
                open_on_submit: None,
                events: Vec::new(),
            }
        }

        fn set_screen(&mut self, next: Screen) {
            if self.screen == next {
                return;
            }
            self.events
                .push(format!("opening:{:?}->{:?}", self.screen, next));
            if self.screen != Screen::Playing {
                self.events.push(format!("closing:{:?}", self.screen));
            }
            self.screen = next;
        }
    }

    impl ChatSubmitHost for FakeChatHost {
        type ChatBox = String;

        fn restore_chat_box(&mut self, chat_box: String) {
            self.chat_box = Some(chat_box);
        }

        fn handle_input(&mut self, message: &str) {
            self.events.push(format!(
                "handle:{message}:screen={:?}:box={:?}",
                self.screen, self.chat_box
            ));
            if let Some(next) = self.open_on_submit {
                self.set_screen(next);
            }
        }

        fn in_bed_chat_active(&self) -> bool {
            self.in_bed_chat && self.sleeping
        }

        fn chat_screen_open(&self) -> bool {
            self.screen == Screen::Chat
        }

        fn clear_in_bed_chat_box(&mut self) {
            self.events.push("clear_in_bed_box".to_owned());
            if let Some(box_text) = self.chat_box.as_mut() {
                box_text.clear();
            }
            self.scroll_resets += 1;
        }

        fn discard_done_chat_without_closing(&mut self) {
            self.events.push("discard_done_without_closing".to_owned());
            self.draft = None;
            self.chat_box = None;
            self.scroll_resets += 1;
        }

        fn close_chat_done(&mut self) {
            if self.in_bed_chat && self.sleeping {
                self.woke_up = true;
                return;
            }
            self.draft = None;
            self.chat_box = None;
            self.scroll_resets += 1;
            if self.screen == Screen::Chat {
                self.set_screen(Screen::Playing);
            }
        }
    }

    #[test]
    fn chat_submit_handles_line_before_closing_and_preserves_opened_screen() {
        // Plain submit: handle runs while chat is still open, then chat closes.
        let mut host = FakeChatHost::open_chat();
        finish_chat_submit(&mut host, "hello".to_owned(), "hello");
        assert_eq!(host.screen, Screen::Playing);
        assert!(host.chat_box.is_none());
        assert!(host.draft.is_none());
        assert_eq!(host.scroll_resets, 1);
        assert_eq!(
            host.events,
            [
                "handle:hello:screen=Chat:box=Some(\"hello\")",
                "opening:Chat->Playing",
                "closing:Chat",
            ]
        );

        // Command/hook opens another screen during submit: that screen stays up
        // while chat state and draft are still cleared.
        let mut host = FakeChatHost::open_chat();
        host.open_on_submit = Some(Screen::Mod);
        finish_chat_submit(&mut host, "/menu".to_owned(), "/menu");
        assert_eq!(host.screen, Screen::Mod);
        assert!(host.chat_box.is_none());
        assert!(host.draft.is_none());
        assert_eq!(host.scroll_resets, 1);
        assert_eq!(
            host.events,
            [
                "handle:/menu:screen=Chat:box=Some(\"/menu\")",
                "opening:Chat->Mod",
                "closing:Chat",
            ]
        );

        // InBedChatScreen: handle runs before the box is emptied and stays open.
        let mut host = FakeChatHost::open_chat();
        host.in_bed_chat = true;
        host.sleeping = true;
        finish_chat_submit(&mut host, "goodnight".to_owned(), "goodnight");
        assert_eq!(host.screen, Screen::Chat);
        assert_eq!(host.chat_box.as_deref(), Some(""));
        assert!(!host.woke_up);
        assert_eq!(
            host.events,
            [
                "handle:goodnight:screen=Chat:box=Some(\"goodnight\")",
                "clear_in_bed_box",
            ]
        );

        // InBedChatScreen where handling opens another screen: preserves that
        // screen and clears chat state without waking the player.
        let mut host = FakeChatHost::open_chat();
        host.in_bed_chat = true;
        host.sleeping = true;
        host.open_on_submit = Some(Screen::Mod);
        finish_chat_submit(&mut host, "/menu".to_owned(), "/menu");
        assert_eq!(host.screen, Screen::Mod);
        assert!(host.chat_box.is_none());
        assert!(host.draft.is_none());
        assert!(!host.woke_up);
        assert_eq!(
            host.events,
            [
                "handle:/menu:screen=Chat:box=Some(\"/menu\")",
                "opening:Chat->Mod",
                "closing:Chat",
                "discard_done_without_closing",
            ]
        );
    }
}
