use super::*;

impl Game<'_> {
    pub(in crate::game) fn show_title_with_registry(
        &mut self,
        mut title: horizon_client::title::Title,
    ) {
        self.native_camera_frame = None;
        title.set_additional_data_packs(self.pack.additional_data.clone());
        title.set_preset_data_source(self.pack.data_changes.clone());
        if !self.screen_hooks_heard() {
            self.screen_state.build.reopened();
            self.title = Some(title);
            self.build_screen();
            return;
        }
        let id = title.mode.id();
        let outcome = self.title_change(Some(id));
        self.screen_state.build.reopened();
        self.title = Some(title);
        // Protected modes show as asked; the replacement option governs a
        // mod screen covering any other title mode.
        let protected = matches!(id, "onboarding" | "ban_notice");
        match outcome {
            Some(Answered {
                answer: ScreenOpening::ModScreen,
                mod_id,
                ..
            }) if !protected
                && !self.mod_screen_blocked()
                && self.settings.file.bool("horizonAllowModScreenReplacement") =>
            {
                self.apply_screen_with_mod_book(Screen::Mod, Some(mod_id));
                self.native_replaced_screen = Some(ReplacedScreen::Title(id));
                self.screen_state.observed = self.observed_now();
                let view = self.screen_change_view(Screen::Mod);
                self.native_screen_init_post(&view);
                return;
            }
            Some(Answered {
                answer: ScreenOpening::Vanilla(target),
                mod_id,
                ..
            }) if !protected && self.apply_vanilla_target(target, mod_id) => {
                return;
            }
            _ => {}
        }
        if self.screen == Screen::Mod {
            self.apply_screen(Screen::Playing, None);
        }
        self.build_screen();
        self.screen_state.observed = self.observed_now();
        self.run_screen_init_post_id(id);
    }
}
