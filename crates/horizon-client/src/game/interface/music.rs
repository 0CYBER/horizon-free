//! `Minecraft.getSituationalMusic` and `getMusicVolume` for the music manager,
//! the local player's ambient sound handlers and the sound engine tick.
use super::Game;
use horizon_client::{
    blocks::Fluid,
    music::{BackgroundMusic, Music, MusicFrequency, Situation},
    options_ui::MusicGroup,
    random_source,
    sound_engine::{SoundInstance, Sounds, TickContext},
};

impl Game<'_> {
    /// `Minecraft.tick` -> `MusicManager.tick`, once per client tick. This
    /// is the pass that asks the native music hooks, which are documented
    /// once a client tick; `WinScreen.tick`'s own earlier pass
    /// (`tick_music_from_win_screen`) ticks only the vanilla manager, so
    /// on the credits the manager runs twice but the hooks and the layers
    /// they feed run once.
    pub(super) fn tick_music(&mut self) {
        self.tick_music_inner(true);
    }
    /// `WinScreen.tick` -> `MusicManager.tick`: the vanilla manager only,
    /// using the last global choice on this screen but never re-running its hooks or layers.
    pub(super) fn tick_music_from_win_screen(&mut self) {
        self.tick_music_inner(false);
    }
    fn tick_music_inner(&mut self, native: bool) {
        // Splitscreen: one music, P1's.
        if self.options.split_guest {
            return;
        }
        let (mut music, mut volume) = if native {
            self.situational_music()
        } else {
            self.win
                .as_ref()
                .and_then(|win| win.resolved_music.clone())
                .unwrap_or_else(|| self.situational_music())
        };
        if native {
            // A native mod's own choice of track and volume, then its layers.
            self.native_music(&mut music, &mut volume);
            if let Some(win) = self.win.as_mut() {
                win.resolved_music = Some((music.clone(), volume));
            }
            let mut layers = Vec::new();
            self.native_music_layers(&mut layers);
            self.music_layers.tick(&layers, &mut self.audio);
        }
        // Options.musicFrequency's listener: MusicManager.setMinutesBetweenSongs.
        let frequency = MusicFrequency::parse(&self.settings.file.name("musicFrequency"));
        if frequency != self.music.frequency {
            self.music.set_frequency(frequency, music.as_ref());
        }
        // The Music page's off tracks leave every pool they play in (the
        // extra off: nothing is filtered, vanilla's pools play as they are).
        let off = if self.settings.extras.music_page {
            &self.settings.extras.music_off[..]
        } else {
            &[][..]
        };
        self.music.set_off(off);
        // LevelLoadingScreen: no new track before the player is in the world.
        // A reconfiguration's ServerReconfigScreen is a plain Screen, not a
        // LevelLoadingScreen: its menu music starts as on any other screen.
        let loading = self.title.is_none()
            && self.player.is_none()
            && self.win.is_none()
            && !self
                .remote
                .as_ref()
                .is_some_and(|r| r.reconfiguring.is_some());
        self.music
            .tick(music.as_ref(), volume, loading, &mut self.audio);
        // Options.musicToast's listener: ToastManager.setMusicToastDisplayState.
        let state = self.settings.file.int("musicToast").clamp(0, 2) as u8;
        if state != self.music_toast_state {
            self.music_toast_state = state;
            self.set_music_toast_state(state);
        }
        // MusicManager's showNowPlayingToast and hideNowPlayingToast calls.
        for show in std::mem::take(&mut self.music.toast_requests) {
            if show {
                self.show_music_toast();
            } else if let Some(toast) = &mut self.now_playing {
                toast.hide();
            }
        }
    }
    /// The Music page's groups: every track the loaded `sounds.json` can play,
    /// by situation (see `music::track_groups`).
    pub(super) fn music_groups(&self) -> Vec<MusicGroup> {
        horizon_client::music::track_groups(&self.audio.engine.registry)
    }
    /// A Music page row: play this track of `event` now.
    pub(super) fn play_music_track(&mut self, event: &str, track: &str) {
        self.music.play_track(event, track, &mut self.audio);
    }
    /// `Options.getFinalSoundSourceVolume(SoundSource.MUSIC)`.
    fn final_music_volume(&self) -> f32 {
        self.settings.master_volume * self.settings.volumes[1]
    }
    /// `ToastManager.setMusicToastDisplayState`: Pause and Pause and Toast make
    /// the toast (the second one shows it at once while music is audible),
    /// Never drops it.
    fn set_music_toast_state(&mut self, state: u8) {
        self.now_playing = (state != 0).then(Default::default);
        if state == 2 && self.final_music_volume() > 0.0 {
            self.show_music_toast();
        }
    }
    fn show_music_toast(&mut self) {
        if self.now_playing.is_none() {
            return;
        }
        let Some(song) = self.now_playing_song() else {
            return;
        };
        let mut title = song;
        let mut description = None;
        if self.add_toast(mod_api::ToastKind::Other, &mut title, &mut description)
            && let Some(toast) = &mut self.now_playing
        {
            toast.title = title;
            toast.description = description;
            toast.show(f64::from(self.settings.notification_display_time));
        }
    }

    /// `NowPlayingToast.getNowPlayingString` of the song the music manager
    /// plays: its file's short language key, slashes as dots.
    fn now_playing_song(&self) -> Option<horizon_client::text::Text> {
        let id = self.music.current_instance()?;
        let location = self
            .audio
            .engine
            .instance(id)?
            .sound
            .as_ref()?
            .location
            .as_str();
        let (namespace, path) = location.split_once(':').unwrap_or(("minecraft", location));
        // Identifier.toShortLanguageKey.
        let key = if namespace == "minecraft" {
            path.to_owned()
        } else {
            format!("{namespace}.{path}")
        }
        .replace('/', ".");
        Some(horizon_client::text::Text::literal(
            horizon_client::lang::get_or(&key, &key),
        ))
    }
    /// `ToastManager.update` (it plays no toast sound for this toast) and
    /// `extractRenderState` for the Now Playing toast, which slides in at the
    /// top left over every screen but the pause screen, and
    /// `PauseScreen.extractRenderState` with its `tick`, which draws the song
    /// name on the pause menu under the Pause and Pause and Toast settings
    /// while music is audible. `hidden` (F1) keeps the toast
    /// timing out without drawing it.
    pub(super) fn draw_music_toast(
        &mut self,
        batch: &mut horizon_client::hud::HudBatch,
        hidden: bool,
    ) {
        let song = self.now_playing_song();
        let Some(toast) = self.now_playing.as_mut() else {
            return;
        };
        toast.update(song.is_some(), &mut self.music_notes);
        let Some(song) = song else {
            return;
        };
        if self.screen == super::Screen::Paused {
            if self.pause_menu && self.final_music_volume() > 0.0 {
                self.music_notes.tick();
                horizon_client::toasts::draw_now_playing(
                    &self.gui.atlas,
                    batch,
                    0.0,
                    &song,
                    self.music_notes.color,
                );
            }
        } else if !hidden
            && self.music_toast_state == 2
            && let Some(toast) = &self.now_playing
        {
            toast.draw(&self.gui.atlas, batch, &self.music_notes);
        }
    }
    /// `Minecraft.tick` -> `SoundManager.tick(pause)`, after the music, with
    /// `pauseAllExcept(MUSIC, UI)` when the game pauses. `resume` is not
    /// here: vanilla calls it from `Gui.setScreen` when the screen becomes
    /// null (`Game::apply_screen` to `Screen::Playing`, and the overlay
    /// closes that return to play), so swapping a pausing screen for a
    /// non-pausing one leaves the paused channels paused.
    pub(super) fn tick_sound_engine(&mut self) {
        self.tick_sound_engine_inner(self.pause, true);
    }
    /// `WinScreen.tick` -> `SoundManager.tick(false)`: the credits tick
    /// the sound manager unpaused even when the credits without the poem
    /// pause the game; the global pass right after ticks it with the
    /// client's pause again (`client_tick_steps`). Only the
    /// `audio.tick(false, ..)` argument differs from that pass: this one
    /// must not run the pause edge or mutate `sound_paused`, or the
    /// global pass would see a fresh mismatch and re-fire
    /// `pauseAllExcept(MUSIC, UI)` every client tick, pausing sounds
    /// started in this pass — vanilla fires it only on the pause
    /// transition. The bundled starts in the shared body are
    /// guarded/drained, so this second pass in a tick starts nothing new.
    pub(super) fn tick_sound_engine_from_win_screen(&mut self) {
        self.tick_sound_engine_inner(false, false);
    }
    fn tick_sound_engine_inner(&mut self, paused: bool, pause_edge: bool) {
        update_bound_entities(self.audio.engine.bound_entities(), |id| {
            self.sound_entity_state(id)
        });

        if pause_edge && paused != self.sound_paused {
            if paused {
                self.audio.pause();
            }
            self.sound_paused = paused;
        }
        if self.mod_sounds_paused != self.audio.engine.all_paused() {
            self.audio.set_all_paused(self.mod_sounds_paused);
        }
        let (vehicle, carts) = self.start_cart_sounds();
        let mobs = self.start_mob_sounds();
        let ridden = self.start_riding_sound();
        let (player_position, player_speed_sqr, player_fall_flying) =
            self.player.as_ref().map_or(([0.0; 3], 0.0, false), |p| {
                let at = p.position;
                (
                    [at.x, at.y, at.z],
                    p.velocity.length_squared(),
                    p.fall_flying,
                )
            });
        // LocalPlayer.onSyncedDataUpdated: starting to glide starts the
        // elytra's flying sound.
        if player_fall_flying && !self.was_fall_flying {
            let instance = SoundInstance::elytra(player_position, random_source::create());
            self.audio.play_instance(instance, false);
        }
        self.was_fall_flying = player_fall_flying;
        let ctx = TickContext {
            player_underwater: self.ambience.was_underwater(),
            player_removed: self.player.is_none(),
            vehicle,
            carts,
            mobs,
            frozen: !self.clock.runs_normally(),
            player_position,
            player_speed_sqr,
            player_fall_flying,
            ridden,
            camera_position: self.audio.listener,
        };
        self.audio
            .set_listener_reserve(self.settings.extras.ui_sound_reserve);
        // Client mods' sounds asked for since the last update start with it, then their stops
        // and fades apply.
        self.apply_mod_sounds();
        self.audio.tick(paused, &ctx);
    }
    /// `Minecraft.setLevel` -> `updateLevelInEngines`: `SoundManager.stop()`.
    /// The music manager keeps its stopped track and, on its next tick, waits
    /// the level's music delay before the next one.
    pub(super) fn stop_sounds_for_new_level(&mut self) {
        self.ambience.clear(&mut self.audio);
        self.audio.stop_all();
        self.audio.unplace_mod_audio_streams();
        // Mod plays still queued for the next audio update go too.
        self.mod_sounds.clear();
    }
    /// `getSituationalMusic` and `getMusicVolume`.
    pub(super) fn situational_music(&self) -> (Option<Music>, f32) {
        let empty = BackgroundMusic::default();
        // The title screen has no player (and no level for the camera probe).
        // A server's client has its player from handleLogin on, before the
        // first teleport makes it here: the camera is still at the origin.
        // A reconfiguration's clearClientLevel drops it again (menu music),
        // so the last server's columns are never probed.
        let eye = if self.title.is_some() {
            None
        } else {
            self.eye_position().or_else(|| {
                self.remote
                    .as_ref()
                    .is_some_and(|r| r.has_level())
                    .then_some([0.0; 3])
            })
        };
        let (background, probe_volume) = match eye {
            Some(eye) => {
                let (dimension, biome) = (self.dim.id(), self.biome_at(eye));
                self.res
                    .music()
                    .at(dimension, biome, world_biomes!(self).pack_file(biome))
            }
            None => (empty, 1.0),
        };
        let situation = Situation {
            // WinScreen.getBackgroundMusic.
            screen_music: self
                .win
                .is_some()
                .then(mod_api::client::music::Music::credits),
            in_world: eye.is_some(),
            in_end: self.dim == super::Dim::End,
            boss_music: self.boss_music(),
            background: &background,
            probe_volume,
            // `getAbilities().instabuild && getAbilities().mayfly`.
            creative: self.creative && self.may_fly(),
            underwater: self.ambience.was_underwater(),
        };
        (situation.music(), situation.volume())
    }
    /// `BiomeManager.getNoiseBiomeAtPosition`: the quart cell holding a position.
    pub(super) fn biome_at(&self, p: [f64; 3]) -> &str {
        let (x, y, z) = (
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        );
        self.world
            .chunks
            .get(&(x >> 4, z >> 4))
            .map_or("minecraft:plains", |c| {
                world_biomes!(self).name(c.biome(x, y, z))
            })
    }
    /// `isEyeInFluid(WATER)`: the eye inside the water of its block column.
    pub(super) fn eye_in_water(&self, x: f64, eye_y: f64, z: f64) -> bool {
        let (bx, by, bz) = (x.floor() as i32, eye_y.floor() as i32, z.floor() as i32);
        let f = self.res.facts().get(self.world.block(bx, by, bz));
        if f.fluid != Fluid::Water {
            return false;
        }
        let above = self.res.facts().get(self.world.block(bx, by + 1, bz));
        let height = if above.fluid == Fluid::Water {
            1.0
        } else {
            f64::from(f.fluid_level) / 9.0
        };
        eye_y <= f64::from(by) + height
    }
}

impl Game<'_> {
    /// The local player's ambient sound handlers (LocalPlayer.tick).
    pub(super) fn tick_ambience(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let feet = [p.position.x, p.position.y, p.position.z];
        let eye_y = feet[1] + f64::from(p.dimensions.eye_height);
        let biome = self.biome_at(feet);
        let mut sounds =
            self.res
                .ambient()
                .at(self.dim.id(), biome, world_biomes!(self).pack_file(biome));
        // `EnvironmentAttributeSystem.addDynamicLayers`: the dimension's timeline tracks
        // evaluate after the dimension and biome layers, so one keyframing
        // `audio/ambient_sounds` replaces the loop sound. Sampled positionally, as
        // `getValue(attribute, pos)` does: the packs' weather and biome post-process
        // layers install after the timelines, so they still override the track, and
        // the current weather levels decide whether a weather entry applies at all.
        let environment = self.dim_environment();
        if environment.has_timeline_layer("audio/ambient_sounds") {
            let (rain, thunder) = self.weather_levels(1.0);
            let clock = |name: &str| self.named_clock_time(name);
            let sampled = environment.value(
                "audio/ambient_sounds",
                &horizon_client::environment::Sample {
                    day_time: self.world.day_time,
                    clock: Some(&clock),
                    rain,
                    thunder,
                    biome: environment.biome(biome),
                    post_biome: environment.biome_post(biome),
                    ..Default::default()
                },
            );
            if let Some(horizon_world::environment_attributes::Value::Other(json)) = sampled {
                sounds = horizon_client::ambience::AmbientSounds::parse(&json);
            }
        }
        let underwater = self.eye_in_water(feet[0], eye_y, feet[2]);
        let world = &self.world;
        let light = |b: [i32; 3]| {
            let l = world.light(b[0], b[1], b[2]);
            (l >> 4, l & 15)
        };
        let (half, height) = (
            f64::from(p.dimensions.width / 2.0),
            f64::from(p.dimensions.height),
        );
        let registry = &self.pack.assets.registry;
        let facts = self.res.facts();
        let bubble_column = horizon_client::ambience::bubble_column_in(
            [
                feet[0] - half,
                feet[1],
                feet[2] - half,
                feet[0] + half,
                feet[1] + height,
                feet[2] + half,
            ],
            |b| {
                let state = world.block(b[0], b[1], b[2]);
                (&*facts.get(state).name == "minecraft:bubble_column").then(|| {
                    registry
                        .state(state)
                        .and_then(|s| s.properties.get("drag"))
                        .is_some_and(|d| d == "true")
                })
            },
        );
        let ctx = horizon_client::ambience::AmbientContext {
            sounds: &sounds,
            position: feet,
            eye_y,
            underwater,
            spectator: self.spectator(),
            light: &light,
            bubble_column,
        };
        self.ambience.tick(&ctx, &mut self.audio);
    }
}

/// Resolve each live entity once per sound tick, even when several sounds name it.
fn update_bound_entities(
    entities: Vec<horizon_client::sound_engine::SoundEntity>,
    mut resolve: impl FnMut(u32) -> Option<horizon_client::sound_engine::SoundEntityState>,
) {
    use horizon_client::sound_engine::SoundEntityState;
    let mut states = std::collections::HashMap::new();
    for entity in entities {
        let previous = entity.state();
        if previous.removed {
            continue;
        }
        let state = *states
            .entry(entity.id)
            .or_insert_with(|| resolve(entity.id));
        entity.update(state.unwrap_or(SoundEntityState {
            removed: true,
            ..previous
        }));
    }
}

#[cfg(test)]
mod bound_lookup_tests {
    use super::update_bound_entities;
    use horizon_client::sound_engine::{SoundEntity, SoundEntityState};

    #[test]
    fn simultaneous_sounds_share_a_lookup_but_follow_each_new_tick() {
        let a = SoundEntity::new(7, [0.0; 3], false);
        let b = SoundEntity::new(7, [1.0; 3], false);
        let mut calls = Vec::new();
        for position in [[24.0, 80.0, -16.0], [25.5, 81.0, -18.0]] {
            update_bound_entities(vec![a.clone(), b.clone()], |id| {
                calls.push(id);
                Some(SoundEntityState {
                    position,
                    silent: true,
                    removed: false,
                })
            });
            assert_eq!(a.state().position, position);
            assert_eq!(b.state().position, position);
            assert!(a.state().silent && b.state().silent);
        }
        assert_eq!(calls, vec![7, 7]);
    }

    #[test]
    fn missing_entities_stop_all_their_sounds_without_reviving_reused_ids() {
        let a = SoundEntity::new(7, [1.0; 3], false);
        let b = SoundEntity::new(7, [2.0; 3], false);
        let mut calls = 0;
        update_bound_entities(vec![a.clone(), b.clone()], |_| {
            calls += 1;
            None
        });
        assert_eq!(calls, 1);
        assert!(a.state().removed && b.state().removed);
        let replacement = SoundEntity::new(7, [3.0; 3], false);
        update_bound_entities(vec![a.clone(), replacement.clone(), b.clone()], |_| {
            calls += 1;
            Some(SoundEntityState {
                position: [4.0; 3],
                silent: false,
                removed: false,
            })
        });
        assert_eq!(calls, 2);
        assert!(a.state().removed && b.state().removed);
        assert_eq!(a.state().position, [1.0; 3]);
        assert_eq!(replacement.state().position, [4.0; 3]);
        assert!(!replacement.state().removed);
    }
}

#[cfg(test)]
mod resume_tests {
    /// `SoundManager.resume` rides `Gui.setScreen(null)`, not the pause
    /// flag: pausing all but music/UI on pause, a swap to a non-pausing
    /// screen resumes nothing, and closing to no screen resumes.
    #[test]
    #[ignore = "daily"]
    fn resume_waits_for_no_screen_not_for_the_pause_flag() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            assert!(!game.audio.engine.game_paused());
            game.pause = true;
            game.tick_sound_engine();
            assert!(
                game.audio.engine.game_paused(),
                "pauseAllExcept(MUSIC, UI) on pause"
            );
            game.set_screen(super::super::Screen::Inventory);
            game.pause = false;
            game.tick_sound_engine();
            assert!(
                game.audio.engine.game_paused(),
                "a non-pausing screen resumes nothing"
            );
            game.set_screen(super::super::Screen::Playing);
            assert!(!game.audio.engine.game_paused(), "setScreen(null) resumes");
            // Closing the pause screen before its first paused sound tick:
            // the pending rising edge must not pause again afterwards.
            game.set_screen(super::super::Screen::Paused);
            game.pause = true;
            game.set_screen(super::super::Screen::Playing);
            game.tick_sound_engine();
            assert!(
                !game.audio.engine.game_paused(),
                "no pending pause after returning to play"
            );
            game.pause = false;
            game.tick_sound_engine();
            assert!(
                !game.audio.engine.game_paused(),
                "still resumed once the pause flag falls"
            );
        });
    }
}

#[cfg(test)]
mod situational_music_tests {
    use super::*;

    /// `Minecraft.getSituationalMusic`: the creative pool needs
    /// `instabuild && mayfly` — a creative player whose mayfly a server
    /// cleared keeps the default music.
    #[test]
    #[ignore = "daily"]
    fn creative_music_waits_for_mayfly() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let mut player = horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
            )
            .unwrap();
            player.ground.on_ground = true;
            game.player = Some(player);
            game.set_mode(horizon_client::command::args::GameMode::Creative);
            let sound = |game: &Game<'_>| game.situational_music().0.map(|m| m.sound);
            assert_eq!(
                sound(game).as_deref(),
                Some("minecraft:music.creative"),
                "instabuild and mayfly: the creative pool"
            );
            game.player.as_mut().unwrap().may_fly = false;
            assert_ne!(
                sound(game).as_deref(),
                Some("minecraft:music.creative"),
                "instabuild without mayfly: the default pool"
            );
        });
    }
}
