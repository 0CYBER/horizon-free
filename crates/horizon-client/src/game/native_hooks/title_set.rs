use super::*;

impl Game<'_> {
    /// A local `Hud.setTitle`, not a server title packet.
    pub(in crate::game) fn set_title(&mut self, title: horizon_client::text::Text) {
        if self.native_window() && self.lan_acting.is_none() {
            self.titles.set_title(title);
        }
    }

    /// A local `Hud.setSubtitle`.
    pub(in crate::game) fn set_subtitle(&mut self, subtitle: horizon_client::text::Text) {
        if self.native_window() && self.lan_acting.is_none() {
            self.titles.set_subtitle(subtitle);
        }
    }

    /// A local `Hud.setTimes`.
    pub(in crate::game) fn set_title_times(&mut self, fade_in: i32, stay: i32, fade_out: i32) {
        if self.native_window() && self.lan_acting.is_none() {
            self.titles.set_times(fade_in, stay, fade_out);
        }
    }

    /// A local `Hud.clearTitles`.
    pub(in crate::game) fn clear_titles(&mut self) {
        if self.native_window() && self.lan_acting.is_none() {
            self.titles.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{ClientHost, ClientTickPreEvent, Hooks, ModEntry, Text};
    use mod_platform::testing::with_mods;

    struct TitleFallback;
    #[mod_api::__subscriptions]
    impl Hooks for TitleFallback {
        fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
            host.set_title_times(5, 40, 5);
            host.set_subtitle(Text::literal("low durability")).unwrap();
            host.set_title(Text::literal("warning")).unwrap();
        }
    }

    fn plain(text: &Option<horizon_client::text::Text>) -> Option<String> {
        text.as_ref().map(|t| t.plain())
    }

    #[test]
    #[ignore = "daily"]
    fn mod_title_set_shows_and_clears_like_a_server_title() {
        let mods: mod_api::Mods =
            vec![ModEntry::new("title-fallback", Box::new(TitleFallback))].into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.options.execution_role = ExecutionRole::Client;
                game.fire_client_tick_pre();
                assert_eq!(plain(&game.titles.title).as_deref(), Some("warning"));
                assert_eq!(
                    plain(&game.titles.subtitle).as_deref(),
                    Some("low durability")
                );
                // Timer restarted with the times set before the title: 5 + 40 + 5.
                assert_eq!(game.titles.time, 50);
                // Subtitle alone does not restart the timer.
                game.titles.time = 12;
                game.set_subtitle(horizon_client::text::Text::literal("still low"));
                assert_eq!(game.titles.time, 12);
                // A negative time keeps the current part; a showing title restarts.
                game.set_title_times(-1, 100, -1);
                assert_eq!(
                    (game.titles.fade_in, game.titles.stay, game.titles.fade_out),
                    (5, 100, 5)
                );
                assert_eq!(game.titles.time, 110);
                game.clear_titles();
                assert_eq!(game.titles.title, None);
                assert_eq!(game.titles.subtitle, None);
                assert_eq!(game.titles.time, 0);
                // Fade times survive a clear, as vanilla's clearTitles leaves them.
                assert_eq!(
                    (game.titles.fade_in, game.titles.stay, game.titles.fade_out),
                    (5, 100, 5)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mod_title_set_respects_client_and_guest_guards() {
        let mods: mod_api::Mods =
            vec![ModEntry::new("title-fallback", Box::new(TitleFallback))].into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                for role in [
                    ExecutionRole::IntegratedServer,
                    ExecutionRole::DedicatedServer,
                ] {
                    game.options.execution_role = role;
                    game.fire_client_tick_pre();
                    assert_eq!(game.titles.title, None);
                    assert_eq!(
                        (game.titles.fade_in, game.titles.stay, game.titles.fade_out),
                        (10, 70, 20)
                    );
                }
                game.options.execution_role = ExecutionRole::Client;
                game.lan_acting = Some(17);
                game.fire_client_tick_pre();
                assert_eq!(game.titles.title, None);
                game.lan_acting = None;
                game.fire_client_tick_pre();
                assert_eq!(plain(&game.titles.title).as_deref(), Some("warning"));
            });
        });
    }
}
