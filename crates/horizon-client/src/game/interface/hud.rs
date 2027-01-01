//! The HUD pass: `hud_into` over every screen, and `hud_layers_into`, the
//! world's HUD and the screen over it, laid out into one `HudBatch`.
use super::subtitles::{Subtitles, in_game_ui, subtitles};
use super::{Game, GuiMetrics, Screen};
use horizon_client::{
    hud::{HudAtlas, HudBatch},
    hud_layout, hud_overlays,
};
use std::time::Duration;

impl Game<'_> {
    pub(super) fn gui_metrics(
        size: [u32; 2],
        inputs: horizon_client_render::hud::GuiScale,
    ) -> GuiMetrics {
        let gui =
            horizon_client_input::window::GuiSize::new(size, inputs.requested, inputs.unicode);
        GuiMetrics {
            screen: size,
            gui,
            scale: gui.scale as f32,
            width: gui.size[0] as f32,
            height: gui.size[1] as f32,
        }
    }

    pub(super) fn pointer_metrics(&self) -> Option<GuiMetrics> {
        let renderer = self.renderer.as_ref()?;
        let viewport = [renderer.config.width, renderer.config.height];
        let mut metrics = Self::gui_metrics(viewport, self.settings.gui_scale_inputs());
        // Split windows already sent a position relative to this player's viewport.
        if !self.options.paced_by_split
            && let Some(state) = self.resize_state
        {
            let size = state.size;
            if size.width != 0 && size.height != 0 {
                metrics.screen = [size.width, size.height];
            }
        }
        Some(metrics)
    }
    #[cfg(test)]
    pub(super) fn hud(&mut self, size: [u32; 2]) -> HudBatch {
        let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        self.hud_into(size, &mut batch);
        batch
    }
    pub(super) fn hud_into(&mut self, size: [u32; 2], batch: &mut HudBatch) {
        // Off a world (title, options, Win, a prompt before joining) the HUD shows nothing to
        // keep clear of; `hud_layers_into` fills it in once the world's HUD draws.
        let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
        self.ui.room = horizon_client::hud_kit::room::Room::new(gui.width, gui.height);
        // What the HUD layers draw now is what mods read from the next frame on
        // (`frame_start` at the top of `render_with`).
        self.hud_layers_drawn.begin_hud();
        // The pack prompt replaces the connecting screen (setScreen), but
        // in game it opens over the world.
        if (self.server_packs.prompt.is_some()
            || self.code_of_conduct.is_some()
            || self.dialog_open())
            && self.player.is_none()
        {
            batch.reset_with_gui_size(gui.gui);
        } else {
            self.hud_layers_into(size, batch);
        }
        // Vanilla's confirmation replaces the dialog as the screen.
        if self.command_prompt.is_none() {
            self.draw_dialog(batch);
        }
        self.draw_pack_prompt(batch);
        self.draw_code_of_conduct(batch);
        self.apply_pending_mod_link();
        self.draw_link_prompt(batch);
        self.draw_command_prompt(batch);
        // The ToastManager draws over every screen, the title and the
        // options included: the narrator's and the mods' toasts follow the
        // player there.
        self.draw_narrator_toast(batch);
        self.draw_mod_toasts(batch);
        // Gui.extractRenderState: the debug overlay comes after the screen
        // and the toasts, so it is over everything, menus included.
        self.draw_debug_overlay(batch, size);
        self.frame_graph
            .draw(self.settings.horizon.overlay, batch, &self.gui.atlas);
        self.draw_pad_over_hud(batch);
        #[cfg(target_os = "android")]
        self.draw_touch_controls(size, batch);
        #[cfg(target_os = "ios")]
        self.draw_touch_over_hud(batch);
    }
    #[cfg(test)]
    pub(super) fn hud_layers(&mut self, size: [u32; 2]) -> HudBatch {
        let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        self.hud_layers_into(size, &mut batch);
        batch
    }
    /// The `hud_status_layout` facts for this frame: the inputs of
    /// `Hud.nextContextualInfoState` and the status rows, collected once before
    /// any of the affected HUD layers draw. `jump_key_down` reads the combined
    /// mapping state, so a keyboard hold counts even when a registered input
    /// source or the pad does not report the jump mapping (`input_holds` alone
    /// would miss it).
    pub(in crate::game) fn hud_status_facts(
        &self,
        spectator: bool,
        jumpable_vehicle: bool,
        has_experience: bool,
        experience_recent: bool,
        has_waypoints: bool,
        vanilla_contextual_bar: hud_layout::ContextualBar,
    ) -> hud_layout::HudStatusFacts {
        hud_layout::HudStatusFacts::new(
            matches!(
                self.mode,
                horizon_client::command::args::GameMode::Survival
                    | horizon_client::command::args::GameMode::Adventure
            ),
            self.riding.is_some(),
            if spectator {
                0
            } else {
                self.vehicle_health_hearts()
            },
            jumpable_vehicle,
            self.keys.held(horizon_client::actions::Action::Jump),
            jumpable_vehicle && self.mount_jump_charging(),
            has_experience,
            experience_recent,
            self.experience_bar_pinned(),
            has_waypoints,
            vanilla_contextual_bar,
        )
    }
    pub(super) fn hud_layers_into(&mut self, size: [u32; 2], batch: &mut HudBatch) {
        self.input_hud_begin();
        if self.title.is_some() {
            self.score.clear_sidebar_cache();
            self.flush_skin_atlas();
        }
        batch.reset(size, self.settings.gui_scale_inputs());
        batch.glint_colour = self.pvp_glint_texel();
        batch.game_time = horizon_client::gfx::shader_game_time(
            self.world.game_time,
            self.clock.fraction() as f32,
        );
        let (w, h) = (batch.width, batch.height);
        // DialogScreen keeps its previous screen for closing, but only the
        // active screen is rendered by Gui.extractRenderState.
        let dialog = self.dialog_open();
        // HDR calibration ends when its page does, whatever moved the screen
        // off Options (a death screen opened by a server, say).
        if self.screen != Screen::Options && self.ui.options.calibration_window.is_some() {
            self.show_calibration((w, h));
        }
        if !dialog && self.screen == Screen::Win {
            self.score.clear_sidebar_cache();
            // Credits frames return before the world skin flush below, and
            // `title` is gone in a world, so drain finished skin downloads
            // here (as the title path does above) before the screen hooks:
            // a hook's `GuiDraw::PlayerFace` for a newly downloaded skin then
            // finds it in the atlas instead of staying on the default skin
            // until the world renders again.
            self.flush_skin_atlas();
            let drawn = self.draw_screen_with_pre_hook(batch);
            if drawn {
                self.draw_win_screen(batch);
            }
            // The early return skips the match below: the hooks still see the
            // screen, after its own drawing.
            self.draw_screen_with_post_hook(batch);
            return;
        }
        if !dialog && self.screen == Screen::Options {
            self.score.clear_sidebar_cache();
            if self.title.is_none() {
                self.flush_skin_slots();
                self.update_remote_skins();
            }
            let drawn = self.draw_screen_with_pre_hook(batch);
            if drawn {
                self.draw_options(batch);
            } else {
                self.ui.options.discard_draw();
            }
            self.draw_screen_with_post_hook(batch);
            self.draw_split_hud(batch, true);
            return;
        }
        self.settle_title_toasts();
        self.answer_graphics_api();
        #[cfg(target_os = "ios")]
        if let (Some(_), Some(window)) = (&self.title, &self.window) {
            super::touch_input::inset_title(window);
        }
        if let Some(title) = &mut self.title {
            title.mods = self.settings.mods.installed.len();
            if self.focused && title.take_onboarding_prompt() {
                super::narrator::say_onboarding_prompt();
            }
            if std::mem::take(&mut title.onboarding_finished) {
                // Options.onboardingAccessibilityFinished.
                self.settings.file.set(
                    "onboardAccessibility",
                    horizon_client::options_file::V::Bool(false),
                );
                self.settings.save(&Self::options_path());
            }
            if let Some(sound) = title.update_toast(self.settings.notification_display_time) {
                self.audio.play(sound, None, 1.0, 1.0);
            }
        }
        if let Some(title) = &self.title {
            for found in title.lan_found_narrations((w, h)) {
                self.say_system_queued(&found);
            }
        }
        if self.screen == Screen::DebugOptions && self.title.is_some() {
            // DebugOptionsScreen replaces the title; no level HUD is behind it.
            let drawn = self.draw_screen_with_pre_hook(batch);
            if drawn {
                self.draw_debug_options(batch);
            }
            self.draw_screen_with_post_hook(batch);
            self.draw_toasts(batch, false);
            self.draw_tutorial_toasts(batch, false);
            self.draw_pack_toasts(batch, false);
            self.draw_music_toast(batch, false);
            return;
        }
        if self.screen == Screen::Mod && self.title.is_some() {
            // A mod's screen replaces the title; no level HUD is behind it.
            let drawn = self.draw_screen_with_pre_hook(batch);
            if drawn {
                self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
                self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            }
            self.draw_screen_with_post_hook(batch);
            if self.title_replacement_up() {
                // The not-affiliated notice is force-drawn over a title
                // replacement, after the mod screen's own drawing.
                if let Some(title) = &self.title {
                    title.draw_notice_text(&self.gui.atlas, batch);
                }
            }
            self.draw_toasts(batch, false);
            self.draw_tutorial_toasts(batch, false);
            self.draw_pack_toasts(batch, false);
            self.draw_music_toast(batch, false);
            return;
        }
        // A link confirmation asked from Options over the title (the Mods
        // screen's Homepage, Issues and License links, Accessibility Help and
        // Browse Mods' Open project page) replaces the title for the frame,
        // with its own render hooks and then the toasts as over the title (#23695).
        if !dialog && self.screen == Screen::ConfirmLink && self.title.is_some() {
            let drawn = self.draw_screen_with_pre_hook(batch);
            if drawn {
                self.draw_confirm_link(batch);
            }
            self.draw_screen_with_post_hook(batch);
            self.draw_toasts(batch, false);
            self.draw_tutorial_toasts(batch, false);
            self.draw_pack_toasts(batch, false);
            self.draw_music_toast(batch, false);
            return;
        }
        if self.title.is_some() {
            // TitleScreen.extractRenderState, then ToastManager over it: vanilla
            // draws the toast manager on every screen, so a pack download or a
            // resource-reload failure still shows on the title (#4428).
            let drawn = self.draw_title_screen_with_pre_hook(batch);
            if drawn && let Some(title) = &self.title {
                let mut decorate = |row: horizon_client::multiplayer::SavedServerRow<'_>,
                                    batch: &mut HudBatch| {
                    self.decorate_server_row(row, batch)
                };
                let decorate =
                    (mod_api::__private::listened(mod_api::HookId::ServerListRowDecorations)
                        && self.title_screen_render_uncovered())
                    .then_some(
                        &mut decorate as &mut horizon_client::multiplayer::DecorateServerRow<'_>,
                    );
                title.set_title_banner_mode(self.settings.extras.title_banner_mode);
                title.draw_with_items(
                    &self.gui.atlas,
                    Some(&self.pack.item_renderer),
                    batch,
                    self.cursor.pixel(),
                    self.settings.file.bool("hideSplashTexts"),
                    self.settings.file.bool("hideServerAddress"),
                    &mut |phase, batch| self.draw_screen_phase(batch, phase),
                    decorate,
                );
            }
            // ScreenEvent.Render.Post over the title's own screens: a mod draws
            // over them here (a pack browser over Create New World, say), and the
            // toasts still come after, as over any screen.
            self.draw_title_screen_with_post_hook(batch);
            self.draw_toasts(batch, false);
            self.draw_tutorial_toasts(batch, false);
            self.draw_pack_toasts(batch, false);
            self.draw_music_toast(batch, false);
            return;
        }
        let atlas_ptr: *const HudAtlas = &self.gui.atlas;
        let _ = atlas_ptr;
        // The ToastManager draws over every screen: a server's packs
        // download while the connection screen shows.
        if self.remote_overlay(batch) {
            self.score.clear_sidebar_cache();
            self.draw_pack_toasts(batch, false);
            self.draw_music_toast(batch, false);
            return;
        }
        // Hud.extractRenderState: F1 (keyToggleGui) hides camera overlays, the
        // crosshair, hotbar, effects, bars, sidebar, action bar, titles and chat;
        // the sleep overlay, debug screen and open screens still draw.
        let spectator = self.spectator();
        let (wi, hi) = (w as i32, h as i32);
        let mut gui_canceled = false;
        if !self.ui.hide_gui {
            self.native_render_gui_pre(&mut gui_canceled);
        }
        // RenderGuiEvent.Pre: a mod's cancel hides the HUD as F1 does.
        let show_hud = !self.ui.hide_gui && !gui_canceled && !self.replay.playing();
        // Hud.extractRenderState asks `Screen.isInGameUi` twice: such a screen
        // defers the subtitles over itself, and keeps them while F1 hides the
        // rest of the HUD.
        let subtitles = subtitles(
            show_hud,
            !dialog && in_game_ui(self.screen, self.book.is_some() || self.sign_edit.is_some()),
        );
        // The mods' layers (`register_gui_layers`) draw among vanilla's while the HUD shows.
        self.begin_hud_layers(show_hud);
        self.ui.room = self.hud_room(w, h, show_hud);
        let mut guide_from = 0;
        let mut draws = std::mem::take(&mut self.hud_draws);
        let mut glyph_scratch = std::mem::take(&mut self.hud_glyph_scratch);
        if show_hud {
            self.draw_spyglass(batch);
            guide_from = batch.vertices.len();
            // Hud.extractCrosshair / extractItemHotbar / extractPlayerHealth /
            // extractVehicleHealth and the experience bar, laid out by hud_layout.
            // Combat feel Legacy hides the attack indicator unless the player keeps it.
            let indicator = if self.pvp_hides_attack_indicator() {
                0
            } else {
                self.settings.attack_indicator
            };
            let delay = horizon_client::attack_strength::delay(self.main_hand_attack_speed());
            let strength = self.hand_strength.scale(0.0, self.main_hand_attack_speed());
            // The 3D crosshair (F3) takes the 2D one's place.
            // Hud.extractCrosshair: a spectator only sees it over something to open.
            if self.camera_type.is_first_person()
                && (!spectator || self.spectator_crosshair())
                && !self.debug_crosshair()
                && !self.overlay_holds_view()
            {
                let attack = (indicator == 1).then_some(strength);
                let full = attack.is_some_and(|a| {
                    hud_layout::full_attack_indicator(a, delay, self.crosshair_living())
                });
                draws.clear();
                hud_layout::crosshair_into(wi, hi, attack, full, &mut draws);
                self.gui_layer("minecraft:crosshair", batch, |g, batch| {
                    // The custom crosshair takes the sprite's place (the first draw); the
                    // attack indicator stays.
                    if g.custom_crosshair() {
                        g.draw_custom_crosshair(batch, wi, hi);
                        hud_layout::paint_with_scratch(
                            batch,
                            &g.gui.atlas,
                            &draws[1..],
                            &mut glyph_scratch,
                        );
                    } else {
                        hud_layout::paint_with_scratch(
                            batch,
                            &g.gui.atlas,
                            &draws,
                            &mut glyph_scratch,
                        );
                    }
                });
            }
            self.gui_layer("minecraft:hotbar", batch, |g, batch| {
                if spectator {
                    g.draw_spectator_hotbar(batch);
                } else {
                    let attack = (indicator == 2).then(|| {
                        let mut progress = strength;
                        g.native_hotbar_attack_indicator_progress(&mut progress);
                        if (0.0..=1.0).contains(&progress) {
                            progress
                        } else {
                            strength
                        }
                    });
                    let partial = g.clock.fraction() as f32;
                    let inputs = hud_layout::HotbarInputs {
                        selected: g.selected as i32,
                        right_handed: !g.settings.main_hand_left,
                        offhand: g.offhand.is_some(),
                        slots: std::array::from_fn(|i| {
                            g.inventory[i]
                                .as_ref()
                                .map(|_| (f32::from(g.hotbar_pop[i]) - partial).max(0.0))
                        }),
                        offhand_pop: (f32::from(g.hotbar_pop[9]) - partial).max(0.0),
                        attack,
                    };
                    draws.clear();
                    hud_layout::hotbar_into(wi, hi, &inputs, &mut draws);
                    batch.stock_hotbar_origin =
                        Some(hud_layout::hotbar_origin(wi, hi).map(|v| v as f32));
                    hud_layout::paint_with_scratch(batch, &g.gui.atlas, &draws, &mut glyph_scratch);
                    let mut items = std::mem::take(&mut g.hotbar_items);
                    for d in &draws {
                        if let hud_layout::GuiDraw::Item { slot, x, y, .. } = *d {
                            let stack = if slot == 40 {
                                g.offhand.as_ref()
                            } else {
                                g.inventory[slot as usize].as_ref()
                            };
                            if let Some(stack) = stack {
                                g.draw_hotbar_item(
                                    &mut items, batch, slot, stack, x as f32, y as f32,
                                );
                            }
                        }
                    }
                    g.hotbar_items = items;
                }
            });
            batch.stock_hotbar_origin = None;
            self.gui_layer("minecraft:effects", batch, |g, batch| {
                // The PvP & HUD effects widget takes the icons' place.
                if !g.pvp_effects_shown() {
                    g.draw_effect_icons(batch);
                }
            });
            // Hud: the action bar and titles draw over the hotbar (nextStratum).
            self.gui_layer("minecraft:boss_overlay", batch, |g, batch| {
                g.draw_boss_bars(batch);
            });
            self.draw_extras(batch);
        }
        if show_hud {
            // Hud.nextContextualInfoState and the status-row layout inputs are collected once,
            // before any of the affected HUD layers draw.
            let has_experience = !self.creative && !spectator;
            let jumpable_vehicle = !spectator && self.jumpable_mount();
            let has_waypoints = self.has_waypoints();
            let experience_recent = self.experience_recent();
            let vanilla_contextual_bar = hud_layout::ContextualBar::next(
                has_waypoints,
                jumpable_vehicle,
                self.mount_jumping(),
                has_experience,
                experience_recent,
                self.experience_bar_pinned(),
            );
            let facts = self.hud_status_facts(
                spectator,
                jumpable_vehicle,
                has_experience,
                experience_recent,
                has_waypoints,
                vanilla_contextual_bar,
            );
            let mut status_layout = hud_layout::HudStatusLayout::vanilla(&facts);
            self.native_hud_status_layout(mod_api::__private::HudStatusLayoutCall {
                facts: &facts,
                layout: &mut status_layout,
            });
            // The mount's hearts.
            let vehicle_hearts = if spectator {
                0
            } else {
                self.draw_mount_hud(batch, wi, hi, facts.vehicle_health_hearts, &status_layout)
            };
            let (visual_ticks, visual_millis) = (self.visual_ticks(), self.visual_millis());
            let kind = (!self.creative && !spectator)
                .then(|| self.player_heart_kind())
                .flatten();
            if let Some(kind) = kind
                && let Some(p) = &mut self.player
            {
                let effects = &self.potions.effects;
                // Hud.extractAirBubbles: `isEyeInFluidMatching`, so the eyes are below
                // the surface, not merely in the water block.
                let under_water = p.is_eye_in_fluid(horizon_client::motion::WATER);
                let inputs = hud_layout::HealthInputs {
                    tick: visual_ticks as i32,
                    millis: visual_millis,
                    health: p.health.health(),
                    max_health: p.attribute("minecraft:max_health").unwrap_or(20.0) as f32,
                    absorption: p.health.absorption(),
                    armor: p
                        .attribute("minecraft:armor")
                        .or_else(|_| p.attribute("armor"))
                        .unwrap_or(0.0) as i32,
                    food: p.health.food.food,
                    saturation: p.health.food.saturation,
                    kind,
                    regeneration: effects.get("regeneration").is_some(),
                    hunger: effects.get("hunger").is_some(),
                    hardcore: self.level.hardcore,
                    damage_cooldown: p.health.hurt.cooldown > 0,
                    air: p.air,
                    max_air: 300,
                    under_water,
                    vehicle_hearts,
                };
                let at = [p.position.x, p.position.y, p.position.z];
                // The native mods' health HUD (`native_health_hud`): a mod
                // that answers draws every row instead.
                let mut native_health_hud = None;
                self.native_health_hud(&inputs, wi, hi, &mut native_health_hud);
                let health_draws: &[hud_layout::GuiDraw] = match &native_health_hud {
                    Some(native) => native.as_slice(),
                    None => {
                        let mut blink = self.health_hud.heart_blink(inputs.tick);
                        self.native_heart_blink(&mut blink);
                        draws.clear();
                        self.health_hud.layout_into_with_heart_blink_and_status(
                            &inputs,
                            wi,
                            hi,
                            blink,
                            &status_layout,
                            &mut draws,
                        );
                        draws.as_slice()
                    }
                };
                self.keep_status_rows(health_draws, wi, hi);
                // The rows draw in one pass here, so a mod's `player_health`
                // layer stands for the armor, food and air rows too.
                self.gui_layer("minecraft:player_health", batch, |g, batch| {
                    hud_layout::paint_with_scratch(
                        batch,
                        &g.gui.atlas,
                        health_draws,
                        &mut glyph_scratch,
                    );
                });
                // Hud.playAirBubblePoppedSound: Player.playSound (PLAYERS), heard
                // by this client only.
                if let Some((volume, pitch)) = self.health_hud.bubble_pop_sound.take() {
                    let players = horizon_client::settings::SOUND_SOURCES
                        .iter()
                        .position(|s| *s == "player")
                        .unwrap_or(0);
                    let capture = self.audio.capture.take();
                    self.audio
                        .play_on(players, "ui.hud.bubble_pop", Some(at), volume, pitch);
                    self.audio.capture = capture;
                }
            }
            // After the health rows (Hud.extractHotbarAndDecorations): jump, locator or XP bar.
            self.gui_layer("minecraft:contextual_info_bar", batch, |g, batch| {
                if status_layout.contextual_bar == hud_layout::ContextualBar::JumpableVehicle {
                    g.draw_jump_bar(batch, wi, hi);
                }
                if status_layout.contextual_bar == hud_layout::ContextualBar::Locator {
                    let (sprite, [x, y, w, h]) = horizon_client::locator_bar::background(wi, hi);
                    horizon_client::ui::nine_slice(
                        batch,
                        &g.gui.atlas,
                        sprite,
                        x as f32,
                        y as f32,
                        w as f32,
                        h as f32,
                        u32::MAX,
                    );
                }
                if has_experience && g.player.is_some() {
                    let atlas = &g.gui.atlas;
                    let width = |s: &str| HudBatch::text_width(atlas, s) as i32;
                    draws.clear();
                    hud_layout::experience_colored_into_with_level(
                        g.pack.polytone_colors.xp_bar,
                        wi,
                        hi,
                        g.experience.progress,
                        g.experience.level,
                        status_layout.contextual_bar == hud_layout::ContextualBar::Experience,
                        status_layout.show_experience_level,
                        &width,
                        &mut draws,
                    );
                    hud_layout::paint_with_scratch(batch, atlas, &draws, &mut glyph_scratch);
                }
                if status_layout.contextual_bar == hud_layout::ContextualBar::Locator {
                    let draws = g.locator_bar_draws(wi, hi);
                    hud_layout::paint_with_scratch(batch, &g.gui.atlas, &draws, &mut glyph_scratch);
                }
            });
            // Hud.extractHotbarAndDecorations, after the contextual bar: the held item's name,
            // or SpectatorGui.extractAction for a spectator (NeoForge's `spectator_tooltip`).
            if spectator {
                self.gui_layer("minecraft:spectator_tooltip", batch, |g, batch| {
                    g.draw_spectator_action(batch);
                });
            } else {
                self.gui_layer("minecraft:selected_item_name", batch, |g, batch| {
                    g.draw_selected_name(batch, !g.creative);
                });
            }
        }
        draws.clear();
        self.hud_draws = draws;
        // Hud.extractSleepOverlay: over all health/food bars, under titles and chat.
        let draws = hud_overlays::sleep_overlay(wi, hi, self.sleep_timer as i32);
        self.gui_layer("minecraft:sleep_overlay", batch, |g, batch| {
            hud_layout::paint_with_scratch(batch, &g.gui.atlas, &draws, &mut glyph_scratch);
        });
        if show_hud {
            self.gui_layer("minecraft:overlay_message", batch, |g, batch| {
                g.draw_overlay_message(batch);
            });
            self.gui_layer("minecraft:title", batch, |g, batch| {
                g.draw_title(batch);
            });
        }
        if !show_hud
            || self
                .gui_layer("minecraft:scoreboard_sidebar", batch, |g, batch| {
                    g.draw_scoreboard(batch);
                })
                .is_none()
        {
            self.score.clear_sidebar_cache();
        }
        if show_hud {
            if subtitles != Subtitles::Hidden {
                self.gui_layer("minecraft:subtitle_overlay", batch, |g, batch| {
                    g.draw_subtitles(batch);
                });
            }
        } else if subtitles == Subtitles::Deferred {
            // F1 hid the HUD, but an in-game screen still shows the subtitles.
            self.gui_layer("minecraft:subtitle_overlay", batch, |g, batch| {
                g.draw_subtitles(batch);
            });
        }
        let atlas = &self.gui.atlas;
        if show_hud
            && let Some((text, at)) = &self.message
            && at.elapsed() < Duration::from_secs(3)
        {
            let tw = HudBatch::text_width(atlas, text);
            batch.text_with_scratch(
                atlas,
                text,
                (w - tw) / 2.0,
                h - 59.0,
                u32::MAX,
                true,
                &mut glyph_scratch,
            );
        }
        // The chat screen draws the focused chat itself; F1 hides the rest.
        let mut tab_list_drawn = false;
        if self.screen == Screen::Chat {
            // The mod layers under the chat stay under the focused chat.
            self.draw_mod_gui_layers(Some("minecraft:chat"), batch);
        } else if show_hud {
            if !self.overlay_holds_view() {
                self.gui_layer("minecraft:chat", batch, |g, batch| g.draw_chat(batch));
            }
            tab_list_drawn = self
                .gui_layer("minecraft:tab_list", batch, |g, batch| {
                    g.draw_tab_list(batch);
                })
                .is_some();
        }
        if !tab_list_drawn {
            // ClientMannequin.tick and PlayerInfo.getSkin don't wait for the
            // HUD: the world's skins still resolve with chat open, F1 or a
            // mod hiding the tab list.
            self.skins_frame_without_tab_list();
        }
        // PackConfirmScreen takes the open screen's place (it comes back once
        // the prompt is answered): the screen under the prompt isn't drawn.
        let screen = if self.server_packs.prompt.is_some() || self.book.is_some() {
            Screen::Playing
        } else {
            self.screen
        };
        // The mod layers above the last vanilla layer drawn. The focused chat is still to
        // come: the ones above it follow it (`draw_chat_screen`).
        let focused_chat = !dialog && screen == Screen::Chat;
        if !focused_chat {
            self.end_hud_layers(batch);
        }
        // Screen.extractBlurredBackground blurs the world and HUD, while the
        // screen's background, widgets, toasts and debug overlay stay sharp.
        batch.blur_at = batch.vertices.len() as u32;
        let drawn = !dialog && self.draw_screen_with_pre_hook(batch);
        match screen {
            _ if !drawn => {}
            Screen::Paused if self.pause_menu => self.draw_pause_menu(batch),
            // PauseScreen(false): only its title, at the top.
            Screen::Paused => {
                self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
                let title = self.translate_with_fallback("menu.paused", "Game Paused");
                horizon_client::widgets::begin_screen(|| {
                    horizon_client::widgets::ScreenInfo::new("paused", title.clone())
                });
                let tw = HudBatch::text_width(&self.gui.atlas, &title);
                batch.text_with_scratch(
                    &self.gui.atlas,
                    &title,
                    ((batch.width / 2.0).floor() - (tw / 2.0).floor()).floor(),
                    10.0,
                    u32::MAX,
                    true,
                    &mut glyph_scratch,
                );
                self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            }
            Screen::GameModeSwitcher => self.draw_gamemode_switcher(batch),
            Screen::Overlay(_) => self.draw_overlay(batch),
            Screen::Dead => self.draw_death_screen(batch),
            Screen::Stats => self.draw_stats(batch),
            Screen::Advancements => self.draw_advancements(batch),
            Screen::Mod => {
                self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
                self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            }
            Screen::WorldOptions => self.draw_world_options(batch),
            Screen::Friends => self.draw_friends_screen(batch),
            Screen::Social => self.draw_social_screen(batch),
            Screen::ServerLinks => self.draw_server_links(batch),
            Screen::ConfirmLink => self.draw_confirm_link(batch),
            Screen::DialogWarning => self.draw_dialog_warning(batch),
            Screen::DemoIntro => self.draw_demo_intro(batch),
            Screen::CommandBlock => self.draw_command_block(batch),
            Screen::BlockEditor => self.draw_block_editor(batch),
            Screen::DebugOptions => self.draw_debug_options(batch),
            Screen::HudEditor => self.draw_hud_editor(batch),
            Screen::TouchEditor => self.draw_touch_editor(batch),
            Screen::Inventory => {
                let from = batch.vertices.len();
                self.draw_inventory(batch);
                self.draw_pad_menu_guide(batch, from);
            }
            Screen::Creative => {
                let from = batch.vertices.len();
                self.draw_creative(batch);
                self.draw_pad_menu_guide(batch, from);
            }
            Screen::Chat => self.draw_chat_screen(batch),
            Screen::Playing | Screen::Options | Screen::Win => {}
        }
        if focused_chat && !drawn {
            self.end_hud_layers(batch);
        }
        self.settle_hud_elements(batch);
        glyph_scratch.clear();
        self.hud_glyph_scratch = glyph_scratch;
        // An ordinary screen's Post follows its tooltips. Gameplay editors
        // own a separate boundary below, at the point they actually draw.
        if !dialog {
            self.draw_screen_with_post_hook(batch);
        }
        self.draw_saving_indicator(batch);
        self.draw_every_toast(batch, !show_hud);
        if !dialog && self.server_packs.prompt.is_none() {
            self.remote_hud(batch);
            self.draw_editor_overlays(batch);
        }
        if show_hud {
            self.draw_pad_guide(batch, guide_from);
        }
    }
}
