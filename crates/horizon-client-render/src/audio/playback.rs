// Sound playback, muffle control, pause/resume, mod sounds, and Sounds trait implementation.

impl Audio {
    /// A mod's muffle (`native_muffle_sounds`): `amount` (0 to 1) of every sound's volume taken
    /// away and `lowpass` (0 to 1) dulling it, from untouched to a 300 Hz low-pass, fading in a
    /// straight line to none over `ticks` client ticks; the sound events in `exempt` (namespaced,
    /// `mymod:ear.ringing`) play clearly through it, those already playing too. It replaces any
    /// muffle in place; `ticks` 0 or no strength ends it. The output's, so in splitscreen every
    /// player hears it. False for an amount or strength outside 0 to 1.
    pub fn muffle(&mut self, amount: f32, lowpass: f32, ticks: u32, exempt: &[&str]) -> bool {
        if !(0.0..=1.0).contains(&amount) || !(0.0..=1.0).contains(&lowpass) {
            return false;
        }
        let on = ticks > 0 && (amount > 0.0 || lowpass > 0.0);
        let exempt = if on {
            exempt
                .iter()
                .map(|e| crate::sound_events::normalize(e))
                .collect()
        } else {
            Vec::new()
        };
        self.engine.set_unmuffled(exempt, &mut self.backend);
        self.muffle = on.then_some(MuffleFade {
            amount,
            lowpass,
            ticks,
            left: ticks,
        });
        self.set_muffle_level(self.muffle.map_or([0.0; 2], |fade| fade.level()));
        true
    }
    fn set_muffle_level(&mut self, level: [f32; 2]) {
        let mut old_bus = Vec::new();
        if let Ok(mut m) = self.backend.mixer.lock() {
            m.muffle.target = level;
            if level != [0.0; 2] {
                self.muffle_release_pending = false;
            } else if !m.muffle.active() {
                self.muffle_release_pending = false;
                old_bus = std::mem::take(&mut m.muffle.bus);
            } else {
                self.muffle_release_pending = true;
            }
        } else {
            self.muffle_release_pending = level == [0.0; 2];
        }
        drop(old_bus);
    }
    fn try_release_muffle_bus(&mut self) {
        let mut old_bus = Vec::new();
        if let Ok(mut m) = self.backend.mixer.lock() {
            if m.muffle.target != [0.0; 2] {
                self.muffle_release_pending = false;
            } else if !m.muffle.active() {
                self.muffle_release_pending = false;
                old_bus = std::mem::take(&mut m.muffle.bus);
            }
        }
        drop(old_bus);
    }
    fn record_heard(&mut self, event: &str) {
        if let Some(count) = self.heard.get_mut(event) {
            *count += 1;
        } else {
            self.heard.insert(event.to_owned(), 1);
        }
    }
    /// The `uiSoundReserve` extra: positional sounds leave
    /// `sound_engine::HEARD_RESERVE` static channels free (off: vanilla's pool).
    pub fn set_listener_reserve(&mut self, on: bool) {
        self.engine.listener_reserve = if on {
            crate::sound_engine::HEARD_RESERVE
        } else {
            0
        };
    }
    /// `SoundManager.pauseAllExcept(MUSIC, UI)`.
    pub fn pause(&mut self) {
        self.engine.pause_all_except(
            &[crate::sound_engine::MUSIC, crate::sound_engine::UI],
            &mut self.backend,
        );
    }
    /// `SoundManager.resume`: a source a client mod paused stays paused.
    pub fn resume(&mut self) {
        self.engine.resume(&mut self.backend);
    }
    /// A client mod's `sound_source_pause` (`SoundEngine::pause_source`): the sounds of one
    /// `SoundSource` index pause, or carry on.
    pub fn pause_source(&mut self, source: usize, paused: bool) {
        self.engine.pause_source(source, paused, &mut self.backend);
    }
    /// A client mod's `set_sound_source_scale` (`SoundEngine::set_source_scale`): scales a
    /// source's live volume (`0.0..=1.0`) without changing the player's sliders.
    pub fn set_source_scale(&mut self, source: usize, scale: f32) {
        self.engine
            .set_source_scale(source, scale, &mut self.backend);
    }
    /// Effective client-mod volume scale for `source` (`MASTER` included).
    pub fn source_scale(&self, source: usize) -> f32 {
        self.engine.source_scale(source)
    }
    /// A client mod's `set_sounds_paused` (`SoundEngine::set_all_paused`): pauses or resumes
    /// every channel, music and UI included, composing with game pause and per-source pauses.
    pub fn set_all_paused(&mut self, paused: bool) {
        self.engine.set_all_paused(paused, &mut self.backend);
    }
    /// `SoundManager.stop()`: every sound.
    pub fn stop_all(&mut self) {
        self.engine.stop_all(&mut self.backend);
        if let Ok(mut mixer) = self.backend.mixer.lock() {
            mixer.discard_tails(self.backend.owner);
        }
    }
    /// `SoundManager.reload` (resource packs changed): stop every sound, then
    /// read sound events and sound files from the new resource root.
    pub fn reload(&mut self, root: &ResourceSource) {
        self.reload_with(root, SoundRegistry::load(root));
    }
    /// [`Self::reload`] with the root's sound events already read
    /// (`SoundRegistry::load`, which a pack reload runs off the render thread).
    pub fn reload_with(&mut self, root: &ResourceSource, registry: SoundRegistry) {
        self.stop_all();
        self.engine.registry = registry;
        self.backend.root = root.to_owned();
        // A queued decode retains its old resource generation and cache. Dropping
        // the sender lets it finish without populating the new generation's cache.
        self.backend.decoder = None;
        self.backend.cache = Arc::new(Mutex::new(SoundCache::default()));
    }
    /// Reserve the seed of a local level request before its cancellable hooks run.
    pub fn next_sound_seed(&mut self) -> i64 {
        self.random.next_long()
    }
    /// Play a sound event at a world position, as `ClientLevel.playLocalSound`
    /// (a `SimpleSoundInstance` seeded from the level random), or relative to
    /// the listener without attenuation (`None`).
    pub fn play(&mut self, event: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32) {
        let seed = self.random.next_long();
        self.play_seeded(event, at, volume, pitch, seed, None);
    }
    /// `ClientLevel.playLocalSound` with `distanceDelay`: a sound more than 10
    /// blocks from the camera starts `sqrt(distance) / 40` seconds later.
    pub fn play_distance_delayed(
        &mut self,
        event: &str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        camera: [f64; 3],
    ) {
        let distance_sqr: f64 = (0..3).map(|i| (at[i] - camera[i]).powi(2)).sum();
        if distance_sqr <= 100.0 {
            self.play(event, Some(at), volume, pitch);
            return;
        }
        self.play_after(
            event,
            at,
            volume,
            pitch,
            (distance_sqr.sqrt() / 40.0 * 20.0) as i32,
        );
    }
    /// `play` at a world position, starting `ticks` sound-engine ticks (20 a
    /// second) from now: `SoundEngine.playDelayed`.
    pub fn play_after(&mut self, event: &str, at: [f64; 3], volume: f32, pitch: f32, ticks: i32) {
        let seed = self.random.next_long();
        let normalized = crate::sound_events::normalize_cow(event);
        let source = crate::settings::sound_source(&normalized);
        if let Some(capture) = self.capture.as_mut() {
            capture.push(CapturedSound {
                event: event.to_owned(),
                fixed_range: None,
                position: at,
                volume,
                pitch,
                source,
                entity: None,
                except_entity: None,
            });
        }
        self.record_heard(event);
        self.sync_volumes();
        let instance = SoundInstance::at(
            &normalized,
            source,
            volume,
            pitch,
            LegacyRandom::new(seed),
            at,
        );
        let id = self.engine.add(instance, false);
        self.engine.play_delayed(id, ticks);
    }
    /// A client mod's sound (`ClientHost::play_local_sound`), as its `SoundPlay` gives it,
    /// starting `after` sound-engine ticks from now (`SoundEngine.playDelayed`) or at once.
    pub fn play_mod_sound(&mut self, sound: &mod_api::SoundPlay, after: u32) -> InstanceId {
        let seed = self.random.next_long();
        if let Some(capture) = self.capture.as_mut().filter(|_| !sound.relative) {
            capture.push(CapturedSound {
                event: sound.identifier.clone(),
                fixed_range: None,
                position: sound.position,
                volume: sound.volume,
                pitch: sound.pitch,
                source: sound.source.index(),
                entity: None,
                except_entity: None,
            });
        }
        self.record_heard(&sound.identifier);
        let mut instance = SoundInstance::from_play(sound, LegacyRandom::new(seed));
        instance.identifier = crate::sound_events::normalize(&sound.identifier);
        // Tickable, so the engine applies a fade's volume each tick it plays; and it may start
        // silent (`canStartSilent`, as vanilla's tickable loops), so a play at volume 0 is
        // still there when a fade raises it.
        instance.ticking = crate::sound_engine::Ticking::Mod { fade: None };
        instance.can_start_silent = true;
        if after == 0 {
            self.play_instance(instance, false).0
        } else {
            self.sync_volumes();
            let id = self.engine.add(instance, false);
            self.engine.play_delayed(id, after as i32);
            id
        }
    }
    /// Where a client mod's sound (`SoundRef`) is.
    pub fn mod_sound_state(&self, id: InstanceId) -> mod_api::SoundState {
        self.engine.mod_sound_state(id)
    }
    /// A client mod's `SoundRef::stop`.
    pub fn stop_mod_sound(&mut self, id: InstanceId) {
        self.engine.stop_for_good(id, &mut self.backend);
    }
    /// A client mod's `SoundRef::fade`; a fade to 0 at once stops it as `stop_mod_sound` does.
    pub fn fade_mod_sound(&mut self, id: InstanceId, volume: f32, ticks: u32) {
        if ticks == 0 && volume <= 0.0 {
            self.stop_mod_sound(id);
        } else if let Some(instance) = self.engine.instance_mut(id) {
            instance.fade_to(volume, ticks);
        }
    }
    /// A client mod's `SoundRef::set_pitch`: its sound plays at `pitch` from this update.
    pub fn pitch_mod_sound(&mut self, id: InstanceId, pitch: f32) {
        if let Some(instance) = self.engine.instance_mut(id) {
            instance.pitch_to(pitch);
        }
    }
    /// A client mod's own samples (`ClientHost::play_local_pcm`): `samples` interleaved, -1 to
    /// 1, `channels` to a frame at `rate`, played as `sound` says (its event names the play for
    /// hooks, muffle exemptions and a subtitle, but no file of it is loaded), beginning `start`
    /// frames in. It goes through the engine as `play_mod_sound`'s: the source's volume slider,
    /// pausing, fades and the channel limits all apply.
    pub fn play_mod_pcm(
        &mut self,
        sound: &mod_api::SoundPlay,
        samples: Arc<Vec<f32>>,
        rate: u32,
        channels: u16,
        start: u64,
        after: u32,
    ) -> InstanceId {
        self.backend.mod_pcm_next += 1;
        let location = format!("{MOD_PCM_LOCATION}{}", self.backend.mod_pcm_next);
        self.backend.mod_pcm.insert(
            location.clone(),
            ModPcm {
                samples: Some((samples, rate, channels)),
                start,
                instance: None,
            },
        );
        let seed = self.random.next_long();
        self.record_heard(&sound.identifier);
        let mut instance = SoundInstance::from_play(sound, LegacyRandom::new(seed));
        instance.identifier = crate::sound_events::normalize(&sound.identifier);
        instance.ticking = crate::sound_engine::Ticking::Mod { fade: None };
        instance.can_start_silent = true;
        instance.event = Some(
            self.engine
                .registry
                .get(&instance.identifier)
                .and_then(|event| event.subtitle.clone()),
        );
        instance.sound = Some(Sound {
            location: location.clone(),
            volume: crate::sound_events::Sampled::Constant(1.0),
            pitch: crate::sound_events::Sampled::Constant(1.0),
            weight: 1,
            event: false,
            stream: false,
            preload: false,
            attenuation_distance: 16,
        });
        instance.chosen = true;
        let id = if after == 0 {
            self.play_instance(instance, false).0
        } else {
            self.sync_volumes();
            let id = self.engine.add(instance, false);
            self.engine.play_delayed(id, after as i32);
            id
        };
        if let Some(pcm) = self.backend.mod_pcm.get_mut(&location) {
            pcm.instance = Some(id);
        }
        self.forget_mod_pcm();
        id
    }
    /// Lets go of client mods' samples whose instance is over (a playing channel keeps its own).
    fn forget_mod_pcm(&mut self) {
        let engine = &self.engine;
        self.backend.mod_pcm.retain(|_, pcm| {
            pcm.instance
                .is_none_or(|id| engine.mod_sound_state(id) != mod_api::SoundState::Stopped)
        });
    }
    /// A client mod's `SoundRef::set_position`: the sound moves there from the next tick it
    /// plays, as a tickable sound following its entity does.
    pub fn move_mod_sound(&mut self, id: InstanceId, position: [f64; 3]) {
        if let Some(instance) = self.engine.instance_mut(id) {
            instance.position = position;
        }
    }
    /// `SoundManager.playDelayed` of an instance the caller made: it starts
    /// `ticks` sound-engine ticks from now.
    pub fn play_instance_after(&mut self, instance: SoundInstance, ticks: i32) {
        self.record_heard(&instance.identifier);
        self.sync_volumes();
        let id = self.engine.add(instance, false);
        self.engine.play_delayed(id, ticks);
    }
    /// `play` for this client only: a sound a packet's handler plays
    /// (`playLocalSound`), which the guests play from that packet themselves.
    pub fn play_unshared(&mut self, event: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32) {
        let capture = self.capture.take();
        self.play(event, at, volume, pitch);
        self.capture = capture;
    }
    /// `play_unshared` on a given `SoundSource` index: a packet handler's
    /// `playLocalSound` that names its source.
    pub fn play_unshared_on(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
    ) {
        let capture = self.capture.take();
        self.play_on(source, event, at, volume, pitch);
        self.capture = capture;
    }
    /// `SimpleSoundInstance.forUI(sound, pitch, volume)`: an unseeded,
    /// relative sound on the UI source, as a screen's widget plays it.
    pub fn play_ui(&mut self, event: &str, pitch: f32, volume: f32) {
        let event = crate::sound_events::normalize_cow(event);
        self.play_instance(
            SoundInstance::for_ui(&event, pitch, volume, crate::random_source::create()),
            false,
        );
    }
    /// `AbstractWidget.playButtonClickSound`: an unseeded, relative UI sound.
    pub fn play_button_click(&mut self) {
        self.play_instance(
            SoundInstance::for_ui(
                "minecraft:ui.button.click",
                1.0,
                0.25,
                crate::random_source::create(),
            ),
            false,
        );
    }
    /// `SoundPreviewHandler.preview`: a category volume slider moved to
    /// `volume` on the title screen's options.
    pub fn preview(&mut self, source: usize, volume: f32) {
        let mut preview = std::mem::take(&mut self.preview);
        preview.preview(self, source, volume);
        self.preview = preview;
    }
    /// An incoming entity-sound packet: retain its seed and category without rebroadcasting it.
    pub fn play_entity_seeded(
        &mut self,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        seed: i64,
        entity: crate::sound_engine::SoundEntity,
    ) {
        self.record_heard(event);
        let event = crate::sound_events::normalize_cow(event);
        let instance = SoundInstance::entity_bound(
            &event,
            source,
            volume,
            pitch,
            LegacyRandom::new(seed),
            entity,
        );
        self.play_instance(instance, false);
    }
    /// A level's entity overload: preserve the emitter and excluded player for
    /// the server broadcaster while the local sound follows the same object.
    pub fn play_bound(
        &mut self,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        entity: crate::sound_engine::SoundEntity,
        except_entity: Option<u32>,
    ) {
        if let Some(capture) = self.capture.as_mut() {
            capture.push(CapturedSound {
                event: event.to_owned(),
                fixed_range: None,
                position: entity.state().position,
                volume,
                pitch,
                source,
                entity: Some(entity.id),
                except_entity,
            });
        }
        let seed = self.random.next_long();
        self.play_entity_seeded(event, source, volume, pitch, seed, entity);
    }
    /// Removal belongs to the old object even if its numeric id is immediately reused.
    pub fn remove_sound_entity(&mut self, id: u32) {
        for entity in self.engine.bound_entity_refs().filter(|e| e.id == id) {
            let mut state = entity.state();
            state.removed = true;
            entity.update(state);
        }
    }
    /// `play` with a sound packet's seed, on a `SoundSource` index (`playSeededSound`).
    pub fn play_seeded(
        &mut self,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        seed: i64,
        source: Option<usize>,
    ) {
        self.play_seeded_event((event, None), at, volume, pitch, seed, source);
    }
    fn play_seeded_event(
        &mut self,
        (event, fixed_range): (&str, Option<f32>),
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        seed: i64,
        source: Option<usize>,
    ) {
        let normalized = crate::sound_events::normalize_cow(event);
        let source = source.unwrap_or_else(|| crate::settings::sound_source(&normalized));
        if let (Some(capture), Some(at)) = (self.capture.as_mut(), at) {
            capture.push(CapturedSound {
                event: event.to_owned(),
                fixed_range,
                position: at,
                volume,
                pitch,
                source,
                entity: None,
                except_entity: None,
            });
        }
        if at.is_some() {
            self.record_heard(event);
        }
        let random = LegacyRandom::new(seed);
        let instance = match at {
            Some(at) => SoundInstance::at(&normalized, source, volume, pitch, random, at),
            None => SoundInstance::new(
                &normalized,
                source,
                volume,
                pitch,
                random,
                false,
                0,
                Attenuation::None,
                [0.0; 3],
                true,
            ),
        };
        self.play_instance(instance, false);
    }
    /// Play a sound on a given `SoundSource` index (`/playsound`).
    pub fn play_on(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = self.random.next_long();
        self.play_on_seeded(source, event, at, volume, pitch, seed);
    }
    /// `SoundEvent.getRange` controls server delivery. The sound asset still
    /// determines the attenuation of local playback.
    pub fn play_on_with_range(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        fixed_range: Option<f32>,
    ) {
        if fixed_range.is_none() {
            return self.play_on(source, event, at, volume, pitch);
        }
        let seed = self.random.next_long();
        self.play_seeded_event((event, fixed_range), at, volume, pitch, seed, Some(source));
    }
    /// [`Self::play_on_with_range`] at volume and pitch 1, with the seed when the entity that
    /// makes the sound draws it.
    pub fn play_with_range(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        fixed_range: Option<f32>,
        seed: Option<i64>,
    ) {
        let seed = seed.unwrap_or_else(|| self.random.next_long());
        self.play_seeded_event((event, fixed_range), at, 1.0, 1.0, seed, Some(source));
    }
    /// A level sound with an explicit category and seed, as received from the server.
    pub fn play_on_seeded(
        &mut self,
        source: usize,
        event: &str,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        self.play_seeded(event, at, volume, pitch, seed, Some(source));
    }
    /// `SimpleSoundInstance.forJukeboxSong` at a jukebox; the handle stays
    /// until `release`.
    pub fn play_jukebox_song(&mut self, event: &str, pos: [i32; 3]) -> InstanceId {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        let event = crate::sound_events::normalize_cow(event);
        // Keep the sound's random stream inside the audio engine. Allocating a
        // new RandomSource here runs on the game thread and shifts entity
        // RandomSource.create() draws in local parity runs.
        let instance =
            SoundInstance::for_jukebox_song(&event, at, LegacyRandom::new(self.random.next_long()));
        self.play_instance(instance, true).0
    }
    /// Stop and drop a held instance.
    pub fn stop_and_release(&mut self, id: InstanceId) {
        self.stop_instance(id);
        self.release(id);
    }
    /// `SoundBufferLibrary.enumerate`: the decoded buffers kept and their bytes.
    pub fn cache_stats(&self) -> (usize, usize) {
        self.backend
            .cache
            .lock()
            .map_or((0, 0), |c| (c.entries.len(), c.bytes))
    }
    /// Every sound event id (for command completion).
    /// The engine's table sizes and the mixer's channels (`status`).
    pub fn census(&self) -> serde_json::Value {
        let mut census = self.engine.census();
        census["channels"] = self
            .backend
            .mixer
            .lock()
            .map_or(0, |m| m.channels.len())
            .into();
        census["stream_underruns"] = self.backend.mixer.lock().map_or(0, |m| m.underruns).into();
        if let Ok(cache) = self.backend.cache.lock() {
            census["decoded"] = cache.entries.len().into();
            census["decoded_mib"] = (cache.bytes >> 20).into();
        }
        census
    }
    pub fn event_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.engine.registry.names().cloned().collect();
        v.sort();
        v
    }
    /// `ClientboundStopSoundPacket`: stop the playing sounds of an event
    /// and/or a source.
    pub fn stop_sounds(&mut self, event: Option<&str>, source: Option<usize>) {
        let event = event.map(crate::sound_events::normalize);
        let selection = format!(
            "{} {}",
            source
                .and_then(|s| crate::settings::SOUND_SOURCES.get(s))
                .map_or("*", |s| s),
            event.as_deref().unwrap_or("*")
        );
        *self.stopped.entry(selection).or_default() += 1;
        self.engine
            .stop_matching(event.as_deref(), source, &mut self.backend);
    }
    /// The sounds played since the last call, for the subtitle overlay.
    pub fn take_heard(&mut self) -> Vec<Heard> {
        std::mem::take(&mut self.engine.notifications)
            .into_iter()
            .filter_map(|n| {
                Some(Heard {
                    subtitle: n.subtitle?,
                    at: Some(n.position),
                    range: n.range,
                    looping: n.looping,
                })
            })
            .collect()
    }
    /// Mixes one buffer of audio into `data` (channels: 1 or 2, rate in Hz).
    pub fn mix_buffer(&mut self, data: &mut [f32], channels: usize, rate: u32) {
        if let Ok(mut m) = self.backend.mixer.lock() {
            m.prepare_hrtf(channels, rate);
            mix(&mut m, data, channels, rate);
        }
    }
    #[doc(hidden)]
    pub fn insert_cached_sound(
        &mut self,
        key: &str,
        mut samples: Vec<f32>,
        rate: u32,
        channels: u16,
    ) {
        samples.shrink_to_fit();
        let key = crate::sound_events::normalize_cow(key).into_owned();
        if let Ok(mut c) = self.backend.cache.lock() {
            c.insert(key, Some((std::sync::Arc::new(samples), rate, channels)));
        }
    }
    #[doc(hidden)]
    pub fn backend_live_for_bench(&mut self) {
        self.backend.live = true;
    }
}

impl Sounds for Audio {
    fn engine(&mut self) -> &mut SoundEngine {
        &mut self.engine
    }
    fn play_instance(&mut self, instance: SoundInstance, retain: bool) -> (InstanceId, PlayResult) {
        self.sync_volumes();
        self.bound().play_instance(instance, retain)
    }
    fn play_id(&mut self, id: InstanceId) -> PlayResult {
        self.sync_volumes();
        self.bound().play_id(id)
    }
    fn stop_instance(&mut self, id: InstanceId) {
        self.bound().stop_instance(id);
    }
    fn update_category_volume(&mut self, source: usize, gain: f32) {
        self.bound().update_category_volume(source, gain);
    }
}
