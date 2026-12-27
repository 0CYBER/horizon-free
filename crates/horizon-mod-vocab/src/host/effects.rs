//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The client host's methods of the `effects` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait EffectsClientHost {
    /// Muffles the game's sounds for a while, as ears ringing after a close
    /// blast hear them: `amount` (0 to 1) of every sound's volume is taken
    /// away and `lowpass` (0 to 1) dulls it, from untouched to a 300 Hz
    /// low-pass. Both start in full and fade back in a straight line over
    /// `ticks` client ticks, held while the game is paused. The sound events in
    /// `exempt` (`mymod:ear.ringing`) play clearly through it, those already
    /// playing too, so the mod's own ringing stays sharp. Everything else is
    /// muffled, music and the interface's clicks included. A new call replaces
    /// the muffle in place; `ticks` 0 ends it at once. Nothing changes while no
    /// mod calls it. False, with nothing changed, on a server, for an amount or
    /// strength outside 0 to 1, or for an exempt event that isn't
    /// `namespace:path` or more than 64 of them. API @API:muffle_sounds@.
    #[access(ClientSetup)]
    fn muffle_sounds(&mut self, amount: f32, lowpass: f32, ticks: u32, exempt: &[&str]) -> bool;
    /// Side: client.
    /// Scales `source`'s live volume by `scale` (`0.0` to `1.0`, clamped; `NaN` is ignored),
    /// updating channels already playing too. The scale multiplies the player's volume slider
    /// without changing or saving it, and stays separate from vanilla category fades (such as
    /// music fading). Scaling [`SoundSource::Master`] scales every source. Shared across all
    /// mods (last call wins). No-op on a server.
    #[access(ClientSetup)]
    fn set_sound_source_scale(&mut self, source: SoundSource, scale: f32);
    /// Side: client.
    /// Reads the effective mod volume scale for `source` (`0.0` to `1.0`), including
    /// [`SoundSource::Master`]'s scale for any other source. `1.0` when unscaled or on a server.
    #[access(ClientSetup)]
    fn sound_source_scale(&self, source: SoundSource) -> f32;
    /// Side: client.
    /// Pauses every playing sound (`paused` true), music and UI included, until `false`
    /// resumes them. Takes effect at the next client audio tick, composing with both the
    /// game's own pause and per-source pauses: resuming never unpauses a paused game or a
    /// paused source, and the game resuming never ends a mod's pause. Shared across all mods
    /// (last call wins). No-op on a server.
    #[access(ClientSetup)]
    fn set_sounds_paused(&mut self, paused: bool);
    /// Side: client.
    /// Returns whether a client mod currently has global audio paused via [`Self::set_sounds_paused`].
    /// `false` when unpaused or on a server.
    #[access(ClientSetup)]
    fn sounds_paused(&self) -> bool;
    /// Side: client.
    /// A small local vanilla particle; caller should rate-limit emission.
    #[access(WorldOnly)]
    fn flame_particle(&mut self, at: [f64; 3], soul: bool);
    /// Side: client.
    /// Plays the item activation animation with `stack`, the one a totem of undying shows when it
    /// saves the player (`GameRenderer.displayItemActivation`): the item spins up to the screen
    /// and back for 40 ticks, replacing one already showing. Only the animation: no particles,
    /// sound or rumble, and `item_activation` is not asked. False, with nothing shown, on a
    /// server, with no local player, or for an empty stack.
    #[access(WorldOnly)]
    fn show_item_activation(&mut self, stack: &ItemStack) -> bool;
    /// Side: client.
    /// Plays `sound` for this player only (`SoundPlay`'s event: `minecraft:ui.button.click`,
    /// or a mod's own from its `assets/<id>/sounds.json`): nothing is sent to the server, and
    /// other players don't hear it. It takes `&self`, so a screen, key or mouse hook can play
    /// one: the sound is queued and starts at the next audio update (once a client tick),
    /// `after` ticks counted from then (0 to 1200, a minute; `SoundEngine.playDelayed`). `SoundPlay::ui` plays it at the listener as an interface sound
    /// (`SimpleSoundInstance.forUI`); `SoundPlay::at` at a position in the client's level,
    /// fading with distance (`volume` past 1 carries farther, 16 blocks times the volume), as
    /// thunder heard after the flash or a blast heard when its shock wave arrives. Its
    /// `SoundRef` follows and controls this play: `state`, `stop`, `fade` and `set_pitch`.
    /// `sound.effects` sets per-sound gain, filtering and shared reverb sends from the first
    /// buffer (validated with `SoundEffects::valid`). None, with nothing
    /// played, on a server or for a value out of range; an event the resources don't have plays
    /// nothing, as vanilla's, and its handle reads `Stopped` once the update has tried it.
    #[access(ClientSetup)]
    fn play_local_sound(&self, sound: &SoundPlay, after: u32) -> Option<SoundRef>;
    /// Side: client.
    /// Plays the mod's own samples for this player only, as `play_local_sound` plays a sound
    /// event: an emote's song, a recording or a synthesised tune a mod decoded or made itself.
    /// `samples` are signed 16-bit PCM, interleaved, `channels` (1 or 2) to a frame, at `rate`
    /// frames a second (8000 to 192000); playback begins `start` frames in, to join a song
    /// already under way. `sound` says how it plays, as for `play_local_sound`: its source's
    /// volume slider, its volume, pitch, position, attenuation and looping (a loop restarts
    /// from the first frame). Its event isn't loaded; it names the play for `play_sound` hooks
    /// and `muffle_sounds`' exemptions, and shows that event's subtitle if the resources have
    /// one. The samples are copied, so the slice can be dropped after the call. The `SoundRef`
    /// follows and controls the play as `play_local_sound`'s does, and `set_position` moves it
    /// (a song following its player). None, with nothing played, on a server, for a value out of
    /// range, an empty clip, a `start` past its end or more than 28 800 000 samples (ten
    /// minutes of mono at 48 kHz).
    #[access(ClientSetup)]
    fn play_local_pcm(
        &self,
        sound: &SoundPlay,
        samples: &[i16],
        rate: u32,
        channels: u16,
        start: u32,
        after: u32,
    ) -> Option<SoundRef>;
    /// Side: client.
    /// Pauses every sound of `source` (`paused` true) or carries them on (false), as the pause
    /// menu pauses the world's sounds (`SoundEngine.pauseAllExcept`) but for one source and until
    /// it is carried on: the game's own pause and resume, and a level change, leave a paused
    /// source paused. The pause is the client's, shared by every mod and not counted per mod:
    /// any mod carrying the source on ends it, another mod's pause included. A streamed or
    /// looping sound of it that starts meanwhile (a music disc is streamed), and any sound of
    /// `Music`, starts paused and keeps its channel, so paused `Music` keeps its track and the
    /// music manager starts no other; a track that starts paused shows no Now Playing toast.
    /// Carried on, each plays from where it was, one that started paused from its start. Any
    /// other sound of it doesn't start at all: a block breaking, a raindrop, a note block or a
    /// mod's own one-shot `play_local_sound` (whose `SoundRef` reads `Stopped`), so a long pause
    /// can't use up the sound channels. Only sounds played on that very source: `Master` pauses
    /// the sounds played on master, not every sound. It takes `&self`, so any client hook can
    /// ask: it applies at the next audio update (once a client tick), before the
    /// `play_local_sound` plays asked with it. False on a server.
    #[access(ClientSetup)]
    fn sound_source_pause(&self, source: SoundSource, paused: bool) -> bool;
    /// Side: client.
    /// Returns whether `source` is currently paused via [`Self::sound_source_pause`].
    /// `false` when unpaused or on a server.
    #[access(ClientSetup)]
    fn sound_source_paused(&self, source: SoundSource) -> bool;
    /// Side: client.
    /// Stops every sound of `source` playing, a paused one too, as a stop-sound packet naming
    /// only the source does (`SoundEngine.stop(null, source)`, `/stopsound @s <source>`); a sound
    /// still waiting out a delay isn't playing yet and is left. Stopping `Music` skips the track:
    /// the music manager waits its delay and starts the next one, as after `/stopsound`. It takes
    /// `&self` and applies at the next audio update, before the `play_local_sound` plays asked
    /// with it, which start after the stop. False on a server.
    #[access(ClientSetup)]
    fn sound_source_stop(&self, source: SoundSource) -> bool;
    /// Side: client.
    /// The particles alive in the client's level (`ParticleEngine.countParticles`): 0 once
    /// a clear is asked, and on a server.
    #[access(ClientSetup)]
    fn particle_count(&self) -> u32;
    /// Side: client.
    /// `ParticleEngine.clearParticles`: every particle and emitter goes before the next
    /// frame is drawn or the next particle tick runs, whichever comes first. It takes
    /// `&self`, so a screen or render hook can ask, as with `native_play_local_sound`.
    /// False on a server.
    #[access(ClientSetup)]
    fn clear_particles(&self) -> bool;
    /// Side: client.
    /// ClientLevel.addParticle: submits one local particle through the ordinary provider, camera-distance, setting and population limits. False without a loaded client world or for non-finite input. True means submitted, not necessarily visible.
    #[access(WorldOnly)]
    fn add_particle(&mut self, options: &ParticleOptions, at: [f64; 3], velocity: [f64; 3])
    -> bool;
    /// Side: client.
    /// `add_particle` for a mod's own particle type (`options` names it) with four numbers of
    /// its own: a provider reads them as `ModParticle::state` when the particle spawns. False
    /// for a type that is not a mod's, and for a non-finite number, as for what `add_particle`
    /// refuses.
    #[access(WorldOnly)]
    fn add_particle_data(
        &mut self,
        options: &ParticleOptions,
        data: [f32; 4],
        at: [f64; 3],
        velocity: [f64; 3],
    ) -> bool;
    /// Side: client.
    /// `ClientLevel.createFireworks`: draws a firework's explosions in this client's world as a
    /// bursting rocket draws them (`FireworkParticles.Starter`): each explosion's shape, colours,
    /// fade colours, trail and twinkle, one every other tick. The blast, and the crackle after a
    /// twinkling explosion, play only when `request.audible`, as for a rocket that isn't silent.
    /// Only the picture and the sound: no entity, no damage, nothing sent to the server, and other
    /// players see nothing (a mod's server half tells each client half to draw it). True means
    /// queued; false on a server, without a client player or world, for non-finite input or for
    /// more than 256 explosions. API @API:client_fireworks@.
    #[access(WorldOnly)]
    fn create_fireworks(&mut self, request: &FireworksRequest) -> bool;
    /// Every sound event the client's resources have (`SoundManager.getAvailableSounds`).
    #[access(ClientSetup)]
    fn sound_events(&self) -> Vec<Identifier>;
    /// Side: client.
    /// The output devices sound can play on (`SoundEngine.getAvailableSoundDevices`).
    #[access(ClientSetup)]
    fn audio_devices(&self) -> Vec<String>;
    /// Side: client.
    /// The output device the options ask for (`Options.soundDevice`).
    #[access(ClientSetup)]
    fn audio_device(&self) -> String;
}
/// The handles' client reads of the `effects` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait EffectsClientBackend {
    /// Side: client.
    /// Where a sound `play_local_sound` started is: waiting to start, playing, or over.
    #[access(ClientSetup)]
    fn sound_state(&self, sound: SoundRef) -> Option<SoundState>;
    /// Side: client.
    /// Stops the sound for good: a waiting one never starts and a looping one never repeats.
    #[access(ClientSetup)]
    fn sound_stop(&self, sound: SoundRef) -> bool;
    /// Side: client.
    /// Fades the sound's volume to a target over some unpaused ticks; a fade to 0 stops it at the
    /// end. While the game is paused the fade waits, and an interface or music sound keeps playing.
    #[access(ClientSetup)]
    fn sound_fade(&self, sound: SoundRef, volume: f32, ticks: u32) -> bool;
    /// Side: client.
    /// Plays the sound at `pitch` (as `SoundPlay`'s, held to 0.5 to 2) from the next audio
    /// update; the mixer glides to it, so a pitch set each tick slides between the ticks. False,
    /// changing nothing, for a pitch that isn't a number above 0, a sound that is already over,
    /// and on a server.
    #[access(ClientSetup)]
    fn sound_set_pitch(&self, sound: SoundRef, pitch: f32) -> bool;
    /// Moves the sound to `position` in the client's level from the next audio update, as a
    /// sound following its entity moves: a song played at its player follows them. A relative
    /// sound's position is an offset from the listener. False for a position that isn't finite,
    /// for a sound that is already over, and on a server.
    #[access(ClientSetup)]
    fn sound_set_position(&self, sound: SoundRef, position: [f64; 3]) -> bool;
}
