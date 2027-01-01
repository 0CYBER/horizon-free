//! Vanilla's `SoundEngine` bookkeeping, separated from the mixer: sound
//! instances resolved from the registry with their own random, the channel
//! pools (`Library.CountingChannelPool`), `calculateVolume`/`calculatePitch`,
//! the channel parameters a play sets (gain, pitch, linear attenuation, looping,
//! position, relative), the subtitle notifications, tickable instances,
//! delayed and manually looped sounds, the 20-tick minimum channel lifetime,
//! `isActive`, category gains and stopping by sound or source.
//!
//! The executor is modelled as running every channel task immediately (the
//! sound thread keeps up between ticks); a channel's own end is reported by the
//! backend through `stopped`.
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    sound_events::{Sound, SoundRegistry},
};
use horizon_core::random::LegacyRandom;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

pub mod hooks;

/// `SoundSource` indices (vanilla order).
pub const MASTER: usize = 0;
pub const MUSIC: usize = 1;
pub const RECORDS: usize = 2;
pub const WEATHER: usize = 3;
pub const BLOCKS: usize = 4;
pub const NEUTRAL: usize = 6;
pub const PLAYERS: usize = 7;
pub const AMBIENT: usize = 8;
pub const UI: usize = 10;
/// The pool sizes `Library.init` derives from OpenAL Soft's default 255 mono
/// sources: `clamp((int) sqrt(255), 2, 8)` streaming, the rest static.
pub const STATIC_CHANNELS: usize = 247;
pub const STREAMING_CHANNELS: usize = 8;
/// Static channels only sounds played to the listener (no position) may take
/// while the `uiSoundReserve` extra is on.
pub const HEARD_RESERVE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayResult {
    Started,
    StartedSilently,
    NotStarted,
}
/// `SoundInstance.Attenuation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attenuation {
    None,
    Linear,
}
/// The object an entity-bound sound follows. Clones retain the same object,
/// even after the world replaces another entity with the same numeric id.
#[derive(Clone, Debug)]
pub struct SoundEntity {
    pub id: u32,
    state: Arc<RwLock<SoundEntityState>>,
}
#[derive(Clone, Copy, Debug)]
pub struct SoundEntityState {
    pub position: [f64; 3],
    pub silent: bool,
    pub removed: bool,
}
impl SoundEntity {
    pub fn new(id: u32, position: [f64; 3], silent: bool) -> Self {
        Self {
            id,
            state: Arc::new(RwLock::new(SoundEntityState {
                position,
                silent,
                removed: false,
            })),
        }
    }
    pub fn state(&self) -> SoundEntityState {
        *self.state.read().unwrap()
    }
    pub fn update(&self, state: SoundEntityState) {
        *self.state.write().unwrap() = state;
    }
}

/// The tickable instance kinds Horizon plays (`TickableSoundInstance`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ticking {
    /// Not tickable.
    No,
    /// A compiled native owner updates this instance through `instance_mut`.
    /// The ordinary engine applies gain, pitch and position each unpaused tick;
    /// no vanilla entity behavior overwrites them. Stop and release when done.
    Native,
    /// `EntityBoundSoundInstance`.
    EntityBound,
    /// `BiomeAmbientSoundsHandler.LoopSoundInstance`.
    BiomeLoop {
        fade: i32,
        direction: i32,
    },
    /// `UnderLiquidAmbientSoundInstance`.
    UnderLiquidLoop {
        fade: i32,
    },
    /// `UnderLiquidSubSound`.
    UnderLiquidSub,
    /// `MinecartSoundInstance` following a minecart.
    Minecart {
        cart: u32,
    },
    /// `RidingMinecartSoundInstance` for the player riding a minecart.
    RidingMinecart {
        cart: u32,
        underwater: bool,
    },
    /// `BeeFlyingSoundInstance`, or `BeeAggressiveSoundInstance` when
    /// `aggressive`.
    Bee {
        bee: u32,
        aggressive: bool,
    },
    /// `GuardianAttackSoundInstance`.
    GuardianAttack {
        guardian: u32,
    },
    /// `SnifferSoundInstance`.
    Sniffer {
        sniffer: u32,
    },
    /// `ElytraOnPlayerSoundInstance`: ticks since it started.
    Elytra {
        time: i32,
    },
    /// `RidingEntitySoundInstance` for the player riding a happy ghast
    /// (`underwater_sound` false) or a nautilus (true).
    RidingEntity {
        entity: u32,
        underwater_sound: bool,
    },
    /// A native mod's music layer (`MusicLayers`), whose volume its owner
    /// sets each tick.
    MusicLayer,
    /// A client mod's sound (`play_local_sound`), which its `SoundRef` fades.
    Mod {
        fade: Option<Fade>,
    },
    Directional {
        x_angle: f32,
        y_angle: f32,
    },
}
/// A mod sound's fade in progress: `step` added to the volume each tick it plays, until
/// `left` reaches 0 and the volume is `target`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    pub step: f32,
    pub target: f32,
    pub left: u32,
}
// The volumes are finite (checked where a mod asks for the fade), so equality is total.
impl Eq for Fade {}
/// `DirectionalSoundInstance.setPosition`: the camera plus
/// `Vec3.directionFromRotation(xAngle, yAngle).scale(10.0)`.
fn directional_position(camera: [f64; 3], x_angle: f32, y_angle: f32) -> [f64; 3] {
    use horizon_core::geometry::trig;
    let to_rad = std::f32::consts::PI / 180.0;
    let y = -y_angle * to_rad - std::f32::consts::PI;
    let (y_cos, y_sin) = (trig::cos(f64::from(y)), trig::sin(f64::from(y)));
    let x = -x_angle * to_rad;
    let (x_cos, x_sin) = (-trig::cos(f64::from(x)), trig::sin(f64::from(x)));
    [
        camera[0] + f64::from(y_sin * x_cos) * 10.0,
        camera[1] + f64::from(x_sin) * 10.0,
        camera[2] + f64::from(y_cos * x_cos) * 10.0,
    ]
}
/// What a minecart's sound instances read about it.
#[derive(Clone, Copy, Debug)]
pub struct CartSound {
    pub id: u32,
    pub position: [f64; 3],
    /// `getDeltaMovement().horizontalDistance()`.
    pub speed: f64,
}
/// What a bee's or a guardian's sound instance reads about it.
#[derive(Clone, Copy, Debug)]
pub struct MobSound {
    pub id: u32,
    pub position: [f64; 3],
    /// `getDeltaMovement().horizontalDistance()`.
    pub speed: f64,
    pub baby: bool,
    /// `Bee.isAngry`.
    pub angry: bool,
    /// `isSilent`.
    pub silent: bool,
    /// `Guardian.getAttackAnimationScale(0)`.
    pub attack_scale: f32,
    /// `getTarget() == null && Sniffer.canPlayDiggingSound()`.
    pub sniffer_digging: bool,
}
/// What a `RidingEntitySoundInstance` reads about the mob the player rides.
#[derive(Clone, Copy, Debug)]
pub struct RiddenSound {
    pub id: u32,
    /// `getDeltaMovement().length()`.
    pub speed: f64,
    /// `isSilent`.
    pub silent: bool,
    /// `Entity.isUnderWater`.
    pub underwater: bool,
}
/// What tickable instances read about the player and the entities they follow.
#[derive(Clone, Debug, Default)]
pub struct TickContext {
    pub player_underwater: bool,
    pub player_removed: bool,
    /// The minecart the player rides.
    pub vehicle: Option<u32>,
    /// The minecarts in the level (a missing one has been removed).
    pub carts: Vec<CartSound>,
    /// The bees and guardians in the level (a missing one has been removed).
    pub mobs: Vec<MobSound>,
    /// `!tickRateManager().runsNormally()`.
    pub frozen: bool,
    /// The player's position.
    pub player_position: [f64; 3],
    /// `getDeltaMovement().lengthSqr()` of the player.
    pub player_speed_sqr: f64,
    /// `isFallFlying()` of the player.
    pub player_fall_flying: bool,
    /// The mob the player rides, when it is not a minecart.
    pub ridden: Option<RiddenSound>,
    /// `mainCamera().position()`.
    pub camera_position: [f64; 3],
}
/// `AbstractSoundInstance` and its subclasses' fields.
#[derive(Clone, Debug)]
pub struct SoundInstance {
    live_settings: std::cell::OnceCell<std::cell::RefCell<hooks::LiveSettings>>,
    pub identifier: String,
    pub source: usize,
    pub volume: f32,
    pub pitch: f32,
    pub position: [f64; 3],
    pub looping: bool,
    pub delay: i32,
    pub attenuation: Attenuation,
    pub relative: bool,
    pub random: LegacyRandom,
    pub can_start_silent: bool,
    pub ticking: Ticking,
    /// A stable entity reference, separate from its reusable network id.
    pub bound_entity: Option<SoundEntity>,
    /// `AbstractTickableSoundInstance.stopped`.
    pub stopped: bool,
    /// `sound` after `getOrResolve`, or the sound a caller chose for the
    /// instance (`chosen`).
    pub sound: Option<Sound>,
    /// `soundEvent != null` after `getOrResolve`, and its subtitle.
    pub event: Option<Option<String>>,
    /// The caller picked `sound` itself (the Music page leaves its off tracks
    /// out), so `resolve` keeps it. Every other instance resolves again at each
    /// play, as vanilla's `getOrResolve` does.
    pub chosen: bool,
    /// Per-sound gain, filtering, and shared reverb sends (`SoundPlay::effects`).
    pub effects: mod_api::SoundEffects,
}
impl SoundInstance {
    pub fn new(
        identifier: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        random: LegacyRandom,
        looping: bool,
        delay: i32,
        attenuation: Attenuation,
        position: [f64; 3],
        relative: bool,
    ) -> Self {
        Self {
            live_settings: std::cell::OnceCell::new(),
            identifier: identifier.to_owned(),
            source,
            volume,
            pitch,
            position,
            looping,
            delay,
            attenuation,
            relative,
            random,
            can_start_silent: false,
            ticking: Ticking::No,
            bound_entity: None,
            stopped: false,
            sound: None,
            event: None,
            chosen: false,
            effects: mod_api::SoundEffects::NONE,
        }
    }
    /// `new SimpleSoundInstance(sound, source, volume, pitch, random, x, y, z)`.
    pub fn at(
        id: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        random: LegacyRandom,
        at: [f64; 3],
    ) -> Self {
        Self::new(
            id,
            source,
            volume,
            pitch,
            random,
            false,
            0,
            Attenuation::Linear,
            at,
            false,
        )
    }
    /// `EntityBoundSoundInstance`: initial coordinates are widened floats too.
    pub fn entity_bound(
        id: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        random: LegacyRandom,
        entity: SoundEntity,
    ) -> Self {
        let position = entity.state().position.map(|v| f64::from(v as f32));
        let mut instance = Self::at(id, source, volume, pitch, random, position);
        instance.ticking = Ticking::EntityBound;
        instance.bound_entity = Some(entity);
        instance
    }
    /// `EntityBoundSoundInstance.canPlaySound`, also checked on replay.
    pub fn can_play_sound(&self) -> bool {
        self.bound_entity
            .as_ref()
            .is_none_or(|entity| !entity.state().silent)
    }
    /// `SimpleSoundInstance.forUI(sound, pitch, volume)`.
    pub fn for_ui(id: &str, pitch: f32, volume: f32, random: LegacyRandom) -> Self {
        Self::new(
            id,
            UI,
            volume,
            pitch,
            random,
            false,
            0,
            Attenuation::None,
            [0.0; 3],
            true,
        )
    }
    /// `SimpleSoundInstance.forMusic`.
    pub fn for_music(id: &str, random: LegacyRandom) -> Self {
        Self::new(
            id,
            MUSIC,
            1.0,
            1.0,
            random,
            false,
            0,
            Attenuation::None,
            [0.0; 3],
            true,
        )
    }
    /// A native mod's music layer: a looping, unattenuated track on the music
    /// source that starts silent (`MusicLayers` fades it in).
    pub fn for_music_layer(id: &str, random: LegacyRandom) -> Self {
        let mut s = Self::new(
            id,
            MUSIC,
            0.0,
            1.0,
            random,
            true,
            0,
            Attenuation::None,
            [0.0; 3],
            true,
        );
        s.can_start_silent = true;
        s.ticking = Ticking::MusicLayer;
        s
    }
    /// `SimpleSoundInstance.forJukeboxSong`.
    pub fn for_jukebox_song(id: &str, at: [f64; 3], random: LegacyRandom) -> Self {
        Self::new(
            id,
            RECORDS,
            4.0,
            1.0,
            random,
            false,
            0,
            Attenuation::Linear,
            at,
            false,
        )
    }
    /// `SimpleSoundInstance.forLocalAmbience`.
    pub fn for_local_ambience(id: &str, pitch: f32, volume: f32, random: LegacyRandom) -> Self {
        Self::new(
            id,
            AMBIENT,
            volume,
            pitch,
            random,
            false,
            0,
            Attenuation::None,
            [0.0; 3],
            true,
        )
    }
    /// `SimpleSoundInstance.forAmbientAddition`.
    pub fn for_ambient_addition(id: &str, random: LegacyRandom) -> Self {
        Self::for_local_ambience(id, 1.0, 1.0, random)
    }
    /// `SimpleSoundInstance.forAmbientMood`.
    pub fn for_ambient_mood(id: &str, random: LegacyRandom, at: [f64; 3]) -> Self {
        Self::new(
            id,
            AMBIENT,
            1.0,
            1.0,
            random,
            false,
            0,
            Attenuation::Linear,
            at,
            false,
        )
    }
    /// A relative looping ambient instance (the loop sound constructors).
    fn ambient_loop(id: &str, random: LegacyRandom, looping: bool, ticking: Ticking) -> Self {
        let mut s = Self::new(
            id,
            AMBIENT,
            1.0,
            1.0,
            random,
            looping,
            0,
            Attenuation::Linear,
            [0.0; 3],
            true,
        );
        s.ticking = ticking;
        s
    }
    /// `new BiomeAmbientSoundsHandler.LoopSoundInstance(event)`.
    pub fn biome_loop(id: &str, random: LegacyRandom) -> Self {
        Self::ambient_loop(
            id,
            random,
            true,
            Ticking::BiomeLoop {
                fade: 0,
                direction: 0,
            },
        )
    }
    /// `UnderLiquidAmbientSoundInstance.underwater(player)`.
    pub fn under_liquid_loop(id: &str, random: LegacyRandom) -> Self {
        Self::ambient_loop(id, random, true, Ticking::UnderLiquidLoop { fade: 0 })
    }
    /// `new UnderLiquidSubSound(player, event)`.
    pub fn under_liquid_sub(id: &str, random: LegacyRandom) -> Self {
        Self::ambient_loop(id, random, false, Ticking::UnderLiquidSub)
    }
    /// `new MinecartSoundInstance(minecart)`: silent until the cart rolls.
    pub fn minecart(cart: &CartSound, random: LegacyRandom) -> Self {
        let [x, y, z] = cart.position;
        let mut s = Self::new(
            "minecraft:entity.minecart.riding",
            NEUTRAL,
            0.0,
            1.0,
            random,
            true,
            0,
            Attenuation::Linear,
            [
                f64::from(x as f32),
                f64::from(y as f32),
                f64::from(z as f32),
            ],
            false,
        );
        s.can_start_silent = true;
        s.ticking = Ticking::Minecart { cart: cart.id };
        s
    }
    /// `new RidingMinecartSoundInstance(player, minecart, underwater, event, 0, 0.75, 1)`.
    pub fn riding_minecart(cart: &CartSound, underwater: bool, random: LegacyRandom) -> Self {
        let id = if underwater {
            "minecraft:entity.minecart.inside.underwater"
        } else {
            "minecraft:entity.minecart.inside"
        };
        let mut s = Self::new(
            id,
            NEUTRAL,
            0.0,
            1.0,
            random,
            true,
            0,
            Attenuation::None,
            cart.position,
            false,
        );
        s.can_start_silent = true;
        s.ticking = Ticking::RidingMinecart {
            cart: cart.id,
            underwater,
        };
        s
    }
    /// `new RidingEntitySoundInstance(player, happyGhast, false,
    /// HAPPY_GHAST_RIDING, happyGhast.getSoundSource(), 0, 1, 5)`, from
    /// `LocalPlayer.startRiding`.
    pub fn riding_happy_ghast(ghast: &RiddenSound, random: LegacyRandom) -> Self {
        Self::riding_entity("minecraft:entity.happy_ghast.riding", ghast, false, random)
    }
    /// `new RidingEntitySoundInstance(player, nautilus, true,
    /// nautilus.getRidingSound(), nautilus.getSoundSource(), 0, 1, 5)`, from
    /// `LocalPlayer.startRiding`.
    pub fn riding_nautilus(nautilus: &RiddenSound, zombie: bool, random: LegacyRandom) -> Self {
        let id = if zombie {
            "minecraft:entity.zombie_nautilus.riding"
        } else {
            "minecraft:entity.nautilus.riding"
        };
        Self::riding_entity(id, nautilus, true, random)
    }
    fn riding_entity(
        id: &str,
        entity: &RiddenSound,
        underwater_sound: bool,
        random: LegacyRandom,
    ) -> Self {
        let mut s = Self::new(
            id,
            NEUTRAL,
            0.0,
            1.0,
            random,
            true,
            0,
            Attenuation::None,
            [0.0; 3],
            false,
        );
        s.can_start_silent = true;
        s.ticking = Ticking::RidingEntity {
            entity: entity.id,
            underwater_sound,
        };
        s
    }
    /// `new BeeFlyingSoundInstance(bee)` (or `BeeAggressiveSoundInstance`):
    /// silent until the bee moves.
    pub fn bee(bee: &MobSound, aggressive: bool, random: LegacyRandom) -> Self {
        let id = if aggressive {
            "minecraft:entity.bee.loop_aggressive"
        } else {
            "minecraft:entity.bee.loop"
        };
        let [x, y, z] = bee.position;
        let mut s = Self::new(
            id,
            NEUTRAL,
            0.0,
            1.0,
            random,
            true,
            0,
            Attenuation::Linear,
            [
                f64::from(x as f32),
                f64::from(y as f32),
                f64::from(z as f32),
            ],
            false,
        );
        s.can_start_silent = true;
        s.ticking = Ticking::Bee {
            bee: bee.id,
            aggressive,
        };
        s
    }
    /// `new GuardianAttackSoundInstance(guardian)`: the guardian's own volume
    /// and pitch until its first tick, heard everywhere.
    pub fn guardian_attack(guardian: &MobSound, random: LegacyRandom) -> Self {
        let id = "minecraft:entity.guardian.attack";
        let mut s = Self::new(
            id,
            crate::settings::sound_source(id),
            1.0,
            1.0,
            random,
            true,
            0,
            Attenuation::None,
            guardian.position,
            false,
        );
        s.ticking = Ticking::GuardianAttack {
            guardian: guardian.id,
        };
        s
    }
    /// `new SnifferSoundInstance(sniffer)`: the digging sound, which sits at
    /// the origin (`AbstractSoundInstance` leaves x, y, z at 0) until its
    /// first tick moves it to the sniffer.
    pub fn sniffer(sniffer: u32, random: LegacyRandom) -> Self {
        let mut s = Self::new(
            "minecraft:entity.sniffer.digging",
            NEUTRAL,
            1.0,
            1.0,
            random,
            false,
            0,
            Attenuation::Linear,
            [0.0; 3],
            false,
        );
        s.ticking = Ticking::Sniffer { sniffer };
        s
    }
    /// `new ElytraOnPlayerSoundInstance(player)`: looping at volume 0.1 until
    /// its first tick.
    pub fn elytra(position: [f64; 3], random: LegacyRandom) -> Self {
        let mut s = Self::new(
            "minecraft:item.elytra.flying",
            PLAYERS,
            0.1,
            1.0,
            random,
            true,
            0,
            Attenuation::Linear,
            position,
            false,
        );
        s.ticking = Ticking::Elytra { time: 0 };
        s
    }
    /// `new DirectionalSoundInstance(event, source, random, camera, xAngle,
    /// yAngle)`: volume and pitch 1, heard everywhere alike.
    pub fn directional(
        id: &str,
        source: usize,
        random: LegacyRandom,
        camera: [f64; 3],
        x_angle: f32,
        y_angle: f32,
    ) -> Self {
        let mut s = Self::new(
            id,
            source,
            1.0,
            1.0,
            random,
            false,
            0,
            Attenuation::None,
            directional_position(camera, x_angle, y_angle),
            false,
        );
        s.ticking = Ticking::Directional { x_angle, y_angle };
        s
    }
    pub fn tickable(&self) -> bool {
        self.ticking != Ticking::No
    }
    /// `AbstractSoundInstance.getVolume` (after `resolveAndSelectSound`).
    pub fn get_volume(&mut self) -> f32 {
        self.volume_with(self.volume)
    }
    fn volume_with(&mut self, volume: f32) -> f32 {
        let sample = match &self.sound {
            Some(s) => s.volume.sample(&mut self.random),
            None => 1.0,
        };
        volume * sample
    }
    /// `AbstractSoundInstance.getPitch`.
    pub fn get_pitch(&mut self) -> f32 {
        self.pitch_with(self.pitch)
    }
    fn pitch_with(&mut self, pitch: f32) -> f32 {
        let sample = match &self.sound {
            Some(s) => s.pitch.sample(&mut self.random),
            None => 1.0,
        };
        pitch * sample
    }
    /// `AbstractTickableSoundInstance.stop`.
    fn stop(&mut self) {
        self.stopped = true;
        self.looping = false;
    }
    /// A mod's `SoundRef::fade`: the volume moves to `volume` in equal steps over the next
    /// `ticks` ticks the sound plays, or at once for 0. A fade to 0 stops the sound when it ends,
    /// as `LoopSoundInstance.fadeOut` does. Only a mod's sound fades.
    pub fn fade_to(&mut self, volume: f32, ticks: u32) {
        let Ticking::Mod { fade } = &mut self.ticking else {
            return;
        };
        if ticks == 0 {
            *fade = None;
            self.volume = volume;
            if volume <= 0.0 {
                self.stop();
            }
        } else {
            *fade = Some(Fade {
                step: (volume - self.volume) / ticks as f32,
                target: volume,
                left: ticks,
            });
        }
    }
    /// A mod's `SoundRef::set_pitch`: the pitch its next update plays at, which the mixer
    /// glides to. Only a mod's sound changes pitch this way.
    pub fn pitch_to(&mut self, pitch: f32) {
        if matches!(self.ticking, Ticking::Mod { .. }) {
            self.pitch = pitch;
        }
    }
    /// `TickableSoundInstance.tick`.
    pub fn tick(&mut self, ctx: &TickContext) {
        if let Ticking::Mod { fade } = &mut self.ticking {
            if let Some(mut f) = *fade {
                f.left -= 1;
                if f.left == 0 {
                    *fade = None;
                    self.volume = f.target;
                    if f.target <= 0.0 {
                        self.stop();
                    }
                } else {
                    *fade = Some(f);
                    self.volume += f.step;
                }
            }
            return;
        }
        match &mut self.ticking {
            Ticking::No | Ticking::Native | Ticking::MusicLayer | Ticking::Mod { .. } => {}
            Ticking::EntityBound => {
                let entity = self
                    .bound_entity
                    .as_ref()
                    .expect("entity-bound sound target")
                    .state();
                if entity.removed {
                    self.stop();
                } else {
                    self.position = entity.position.map(|v| f64::from(v as f32));
                }
            }
            Ticking::BiomeLoop { fade, direction } => {
                let stop = *fade < 0;
                *fade += *direction;
                self.volume = (*fade as f32 / 40.0).clamp(0.0, 1.0);
                if stop {
                    self.stop();
                }
            }
            Ticking::UnderLiquidLoop { fade } => {
                if !ctx.player_removed && *fade >= 0 {
                    if ctx.player_underwater {
                        *fade += 1;
                    } else {
                        *fade -= 2;
                    }
                    *fade = (*fade).min(40);
                    self.volume = 0.0f32.max((*fade as f32 / 40.0).min(1.0));
                } else {
                    self.stop();
                }
            }
            Ticking::UnderLiquidSub => {
                if ctx.player_removed || !ctx.player_underwater {
                    self.stop();
                }
            }
            Ticking::Minecart { cart } => {
                let id = *cart;
                let Some(cart) = ctx.carts.iter().find(|c| c.id == id) else {
                    self.stop();
                    return;
                };
                let [x, y, z] = cart.position;
                self.position = [
                    f64::from(x as f32),
                    f64::from(y as f32),
                    f64::from(z as f32),
                ];
                // Its own `pitch` field shadows the instance's, which stays 1.
                let speed = cart.speed as f32;
                self.volume = if speed >= 0.01 && !ctx.frozen {
                    speed.clamp(0.0, 0.5) * 0.7
                } else {
                    0.0
                };
            }
            Ticking::Bee { bee, aggressive } => {
                let (id, aggressive) = (*bee, *aggressive);
                // canPlaySound, then shouldSwitchSounds: the other kind of
                // instance is started in this one's place.
                let Some(bee) = ctx
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .filter(|m| !m.silent && m.angry == aggressive)
                else {
                    self.stop();
                    return;
                };
                let [x, y, z] = bee.position;
                self.position = [
                    f64::from(x as f32),
                    f64::from(y as f32),
                    f64::from(z as f32),
                ];
                let (min, max) = if bee.baby { (1.1, 1.5) } else { (0.7, 1.1) };
                let speed = bee.speed as f32;
                if speed >= 0.01 {
                    // Mth.lerp(Mth.clamp(speed, min, max), min, max).
                    self.pitch = min + speed.clamp(min, max) * (max - min);
                    self.volume = speed.clamp(0.0, 0.5) * 1.2;
                } else {
                    self.pitch = 0.0;
                    self.volume = 0.0;
                }
            }
            Ticking::Elytra { time } => {
                *time += 1;
                let time = *time;
                if ctx.player_removed || (time > 20 && !ctx.player_fall_flying) {
                    self.stop();
                    return;
                }
                let [x, y, z] = ctx.player_position;
                self.position = [
                    f64::from(x as f32),
                    f64::from(y as f32),
                    f64::from(z as f32),
                ];
                let speed = ctx.player_speed_sqr as f32;
                self.volume = if speed >= 1.0e-7 {
                    (speed / 4.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                // Silent for a second, then a second's fade in.
                if time < 20 {
                    self.volume = 0.0;
                } else if time < 40 {
                    self.volume *= (time - 20) as f32 / 20.0;
                }
                self.pitch = if self.volume > 0.8 {
                    1.0 + (self.volume - 0.8)
                } else {
                    1.0
                };
            }
            Ticking::Sniffer { sniffer } => {
                // canPlaySound (`!isSilent`), then `tick`: follow the sniffer
                // while it is alive, has no target and still digs or searches.
                let id = *sniffer;
                let Some(sniffer) = ctx
                    .mobs
                    .iter()
                    .find(|m| m.id == id && !m.silent && m.sniffer_digging)
                else {
                    self.stop();
                    return;
                };
                let [x, y, z] = sniffer.position;
                self.position = [
                    f64::from(x as f32),
                    f64::from(y as f32),
                    f64::from(z as f32),
                ];
                self.volume = 1.0;
                self.pitch = 1.0;
            }
            Ticking::Directional { x_angle, y_angle } => {
                // DirectionalSoundInstance.tick: setPosition.
                let (x_angle, y_angle) = (*x_angle, *y_angle);
                self.position = directional_position(ctx.camera_position, x_angle, y_angle);
                self.attenuation = Attenuation::None;
            }
            Ticking::GuardianAttack { guardian } => {
                let id = *guardian;
                // The client's guardian never has a target of its own, so
                // only its removal or silence ends the loop.
                let Some(guardian) = ctx.mobs.iter().find(|m| m.id == id && !m.silent) else {
                    self.stop();
                    return;
                };
                let [x, y, z] = guardian.position;
                self.position = [
                    f64::from(x as f32),
                    f64::from(y as f32),
                    f64::from(z as f32),
                ];
                let scale = guardian.attack_scale;
                self.volume = 0.0 + 1.0 * scale * scale;
                self.pitch = 0.7 + 0.5 * scale;
            }
            Ticking::RidingEntity {
                entity,
                underwater_sound,
            } => {
                // RidingEntitySoundInstance.tick: canPlaySound, then while the
                // player still rides it, volumeMin (0) when
                // `underwaterSound != entity.isUnderWater()` and else
                // `volumeAmplifier * Mth.clampedLerp(speed, volumeMin, volumeMax)`.
                let (id, underwater_sound) = (*entity, *underwater_sound);
                let Some(entity) = ctx.ridden.filter(|r| r.id == id && !r.silent) else {
                    self.stop();
                    return;
                };
                let speed = entity.speed as f32;
                self.volume = if underwater_sound != entity.underwater || speed < 0.01 {
                    0.0
                } else {
                    5.0 * speed.clamp(0.0, 1.0)
                };
            }
            Ticking::RidingMinecart { cart, underwater } => {
                let (id, underwater) = (*cart, *underwater);
                let found = ctx.carts.iter().find(|c| c.id == id);
                let Some(cart) = found.filter(|c| ctx.vehicle == Some(c.id)) else {
                    self.stop();
                    return;
                };
                if underwater != ctx.player_underwater {
                    self.volume = 0.0;
                } else {
                    // Mth.clampedLerp(speed, 0, 0.75), amplified by 1.
                    let speed = cart.speed as f32;
                    self.volume = if speed >= 0.01 {
                        if speed > 1.0 { 0.75 } else { speed * 0.75 }
                    } else {
                        0.0
                    };
                    self.position = cart.position;
                }
            }
        }
    }
    /// `LoopSoundInstance.fadeOut`.
    pub fn fade_out(&mut self) {
        if let Ticking::BiomeLoop { fade, direction } = &mut self.ticking {
            *fade = (*fade).min(40);
            *direction = -1;
        }
    }
    /// `LoopSoundInstance.fadeIn`.
    pub fn fade_in(&mut self) {
        if let Ticking::BiomeLoop { fade, direction } = &mut self.ticking {
            *fade = 0.max(*fade);
            *direction = 1;
        }
    }
}
/// A sound instance handle.
pub type InstanceId = u64;
/// A backend channel (an OpenAL source).
pub type ChannelId = u64;
/// The OpenAL side: `Channel` operations, all applied immediately.
pub trait Backend {
    /// `Channel.create`.
    fn create(&mut self, streaming: bool) -> Option<ChannelId>;
    /// `Channel.destroy`.
    fn destroy(&mut self, channel: ChannelId);
    fn set_pitch(&mut self, channel: ChannelId, pitch: f32);
    fn set_volume(&mut self, channel: ChannelId, volume: f32);
    /// `Some(max distance)` for `linearAttenuation`, None for `disableAttenuation`.
    fn set_attenuation(&mut self, channel: ChannelId, linear: Option<f32>);
    fn set_looping(&mut self, channel: ChannelId, looping: bool);
    fn set_position(&mut self, channel: ChannelId, position: [f64; 3]);
    fn set_relative(&mut self, channel: ChannelId, relative: bool);
    /// Attach the sound's buffer or stream (when loaded) and play it.
    fn start(&mut self, channel: ChannelId, sound: &Sound, looping: bool);
    fn stop(&mut self, channel: ChannelId);
    fn pause(&mut self, channel: ChannelId);
    fn unpause(&mut self, channel: ChannelId);
    /// `Channel.stopped`.
    fn stopped(&mut self, channel: ChannelId) -> bool;
    /// Configure a newly created channel's parameters in a single backend call.
    fn configure_channel(
        &mut self,
        channel: ChannelId,
        pitch: f32,
        volume: f32,
        attenuation: Option<f32>,
        looping: bool,
        position: [f64; 3],
        relative: bool,
        unmuffled: bool,
        effects: mod_api::SoundEffects,
    ) {
        self.set_pitch(channel, pitch);
        self.set_volume(channel, volume);
        self.set_attenuation(channel, attenuation);
        self.set_looping(channel, looping);
        self.set_position(channel, position);
        self.set_relative(channel, relative);
        self.set_unmuffled(channel, unmuffled);
        self.set_effects(channel, effects);
    }
    /// Update volume, pitch, position, and effects in a single backend call.
    fn update_channel(
        &mut self,
        channel: ChannelId,
        volume: f32,
        pitch: f32,
        position: [f64; 3],
        effects: mod_api::SoundEffects,
    ) {
        self.set_volume(channel, volume);
        self.set_pitch(channel, pitch);
        self.set_position(channel, position);
        self.set_effects(channel, effects);
    }
    /// Batch-update volume, pitch, position, and effects for multiple channels in one backend lock.
    fn update_channels(
        &mut self,
        updates: &[(ChannelId, f32, f32, [f64; 3], mod_api::SoundEffects)],
    ) {
        for &(channel, volume, pitch, position, effects) in updates {
            self.update_channel(channel, volume, pitch, position, effects);
        }
    }
    /// Set per-sound filtering and shared reverb sends. A backend without DSP ignores it.
    fn set_effects(&mut self, _channel: ChannelId, _effects: mod_api::SoundEffects) {}
    /// Destroy multiple channels in a single backend call.
    fn destroy_batch(&mut self, channels: &[ChannelId]) {
        for &channel in channels {
            self.destroy(channel);
        }
    }
    /// Filter which handles have stopped playing in a single pass.
    fn filter_stopped(&mut self, live: &[(u64, ChannelId)], stopped: &mut Vec<u64>) {
        for &(h, c) in live {
            if self.stopped(c) {
                stopped.push(h);
            }
        }
    }
    /// Whether the channel plays clearly through a mod's muffle (`Audio::muffle`): its sound
    /// event is one the mod exempted. A backend without a muffle ignores it.
    fn set_unmuffled(&mut self, _channel: ChannelId, _unmuffled: bool) {}
    /// The channel's first buffer rises from silence instead of starting at its volume: a mod's
    /// sound, which its fades steer. A backend that sets volumes at once ignores it.
    fn set_rising(&mut self, _channel: ChannelId) {}
    /// Pause a channel of a source a client mod paused (`SoundEngine::pause_source`): a playing
    /// one pauses, and one whose sound has not started yet starts paused when it does, where
    /// `pause` (`alSourcePause`) leaves an initial source to start playing. `unpause` lets it go.
    fn hold(&mut self, channel: ChannelId) {
        self.pause(channel);
    }
}
/// The bit of a `SoundSource` index in a set of sources.
fn source_bit(source: usize) -> u16 {
    u32::try_from(source)
        .ok()
        .and_then(|shift| 1u16.checked_shl(shift))
        .unwrap_or(0)
}
/// A `SoundEventListener.onPlaySound` call.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub identifier: String,
    pub subtitle: Option<String>,
    pub position: [f64; 3],
    pub relative: bool,
    pub looping: bool,
    pub range: f32,
}
/// `ChannelAccess.ChannelHandle`.
#[derive(Clone, Copy, Debug)]
struct Handle {
    channel: Option<ChannelId>,
    streaming: bool,
    stopped: bool,
    /// Restore the unedited pitch when a later refresh no longer changes it.
    pitch_edited: bool,
}
/// One operation about to apply a sound's parameters on the game thread.
/// `starting` is true for initial/delayed/loop-replay starts, false for live
/// tickable or category-volume updates. The identifier is the sound event,
/// not its selected file; source is the vanilla SoundSource index.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct SoundPlayback<'a> {
    /// Engine-local handle; not unique across split-screen engines.
    pub instance: InstanceId,
    pub identifier: &'a str,
    pub source: usize,
    pub position: [f64; 3],
    pub relative: bool,
    pub starting: bool,
}
pub type PlaybackHook = fn(&SoundPlayback<'_>, &mut f32, &mut f32, &mut bool);

pub struct SoundEngine {
    pub registry: SoundRegistry,
    playback_hook: Option<PlaybackHook>,
    /// `loaded`: the library opened.
    pub loaded: bool,
    tick_count: i32,
    instances: FxHashMap<InstanceId, SoundInstance>,
    /// Bound instances and those exposed by instance_mut, which can gain or
    /// lose a binding. Only the instance map owns the targets and defines their lifetime.
    binding_candidates: FxHashSet<InstanceId>,
    /// Instances their owner still refers to.
    retained: FxHashSet<InstanceId>,
    next_instance: InstanceId,
    /// `instanceToChannel` (insertion order).
    instance_to_channel: Vec<(InstanceId, u64)>,
    /// O(1) lookup mirror of `instance_to_channel`.
    instance_handle: FxHashMap<InstanceId, u64>,
    handles: FxHashMap<u64, Handle>,
    next_handle: u64,
    /// `instanceBySource`.
    instance_by_source: Vec<(usize, InstanceId)>,
    gain_by_source: [f32; 11],
    /// Client mods' live volume scale per source (`set_source_scale`), kept apart from
    /// `source_volumes` (player sliders) and `gain_by_source` (vanilla fades).
    scale_by_source: [f32; 11],
    ticking: Vec<InstanceId>,
    live_scratch: Vec<(u64, ChannelId)>,
    mapped_scratch: Vec<u64>,
    removed_scratch: Vec<InstanceId>,
    ticking_scratch: Vec<InstanceId>,
    updates_scratch: Vec<(ChannelId, f32, f32, [f64; 3], mod_api::SoundEffects)>,
    destroy_scratch: Vec<ChannelId>,
    /// `queuedSounds` (insertion order).
    queued: Vec<(InstanceId, i32)>,
    delete_time: FxHashMap<InstanceId, i32>,
    queued_tickable: Vec<InstanceId>,
    used: [usize; 2],
    pub limits: [usize; 2],
    /// `Options.getSoundSourceVolume` per source (index 0 is master).
    pub source_volumes: [f32; 11],
    /// A `SoundEventListener` is registered.
    pub listening: bool,
    /// Static channels positional sounds leave free for the ones played to the
    /// listener: 0 as vanilla, `HEARD_RESERVE` with the `uiSoundReserve` extra.
    pub listener_reserve: usize,
    pub notifications: Vec<Notification>,
    /// The client's loop context, rebuilt with each resource generation, for the
    /// sound hooks (`hooks`). Absent on a server, which has no sound.
    loop_context: Option<horizon_world::native_load_context::LoopContext>,
    unmuffled: Vec<String>,
    /// The sources a client mod paused (`pause_source`), a bit each.
    paused_sources: u16,
    /// While the game is paused (`pause_all_except`), the sources it left playing, a bit each.
    game_pause: Option<u16>,
    /// Whether a client mod paused every sound (`set_all_paused`), music and UI included.
    all_paused: bool,
}
fn handle_channel(h: &Handle) -> Option<ChannelId> {
    h.channel
}
impl SoundEngine {
    pub fn new(registry: SoundRegistry) -> Self {
        Self {
            registry,
            playback_hook: None,
            loaded: true,
            tick_count: 0,
            instances: FxHashMap::default(),
            binding_candidates: FxHashSet::default(),
            retained: FxHashSet::default(),
            next_instance: 1,
            instance_to_channel: Vec::new(),
            instance_handle: FxHashMap::default(),
            handles: FxHashMap::default(),
            next_handle: 1,
            instance_by_source: Vec::new(),
            gain_by_source: [1.0; 11],
            scale_by_source: [1.0; 11],
            ticking: Vec::new(),
            live_scratch: Vec::new(),
            mapped_scratch: Vec::new(),
            removed_scratch: Vec::new(),
            ticking_scratch: Vec::new(),
            updates_scratch: Vec::new(),
            destroy_scratch: Vec::new(),
            queued: Vec::new(),
            delete_time: FxHashMap::default(),
            queued_tickable: Vec::new(),
            used: [0, 0],
            limits: [STATIC_CHANNELS, STREAMING_CHANNELS],
            source_volumes: [1.0; 11],
            listening: false,
            listener_reserve: 0,
            notifications: Vec::new(),
            loop_context: None,
            unmuffled: Vec::new(),
            paused_sources: 0,
            game_pause: None,
            all_paused: false,
        }
    }
    /// Sound events exempt from muffling, including channels already playing.
    pub fn set_unmuffled(&mut self, events: Vec<String>, backend: &mut impl Backend) {
        self.unmuffled = events;
        for (id, handle) in &self.instance_to_channel {
            let (Some(instance), Some(channel)) = (
                self.instances.get(id),
                self.handles.get(handle).and_then(handle_channel),
            ) else {
                continue;
            };
            backend.set_unmuffled(channel, self.unmuffled.contains(&instance.identifier));
        }
    }
    /// Isolate a fixture's dispatch from process-wide native installation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_playback_hook(&mut self, hook: PlaybackHook) {
        self.playback_hook = Some(hook);
    }
    fn cancel_playback(&mut self, id: InstanceId, backend: &mut impl Backend) {
        if let Some(instance) = self.instances.get_mut(&id) {
            instance.stop();
        }
        self.stop(id, backend);
    }
    /// Hand an instance to the engine. A retained instance stays until
    /// `release`; others go once the engine no longer refers to them.
    pub fn add(&mut self, instance: SoundInstance, retain: bool) -> InstanceId {
        let id = self.next_instance;
        self.next_instance += 1;
        if instance.bound_entity.is_some() {
            self.binding_candidates.insert(id);
        }
        self.instances.insert(id, instance);
        if retain {
            self.retained.insert(id);
        }
        id
    }
    /// The owner drops its reference.
    pub fn release(&mut self, id: InstanceId) {
        self.retained.remove(&id);
        self.collect(id);
    }
    fn referenced(&self, id: InstanceId) -> bool {
        self.retained.contains(&id)
            || self.instance_handle.contains_key(&id)
            || self.queued.iter().any(|(i, _)| *i == id)
            || self.queued_tickable.contains(&id)
            || self.ticking.contains(&id)
    }
    fn collect(&mut self, id: InstanceId) {
        if !self.referenced(id) {
            self.instances.remove(&id);
            self.binding_candidates.remove(&id);
        }
    }
    /// Table sizes, for soak tests watching what the engine holds.
    pub fn census(&self) -> serde_json::Value {
        // The sounds holding channels, most first: what a soak test hears.
        let mut events: HashMap<&str, usize> = HashMap::new();
        for (id, _) in &self.instance_to_channel {
            if let Some(i) = self.instances.get(id) {
                *events.entry(i.identifier.as_str()).or_default() += 1;
            }
        }
        let mut events: Vec<(&str, usize)> = events.into_iter().collect();
        events.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        events.truncate(12);
        serde_json::json!({
            "events": events,
            "instances": self.instances.len(),
            "playing": self.instance_to_channel.len(),
            "handles": self.handles.len(),
            "ticking": self.ticking.len(),
            "queued": self.queued.len(),
            "used": self.used,
        })
    }
    pub fn instance(&self, id: InstanceId) -> Option<&SoundInstance> {
        self.instances.get(&id)
    }
    pub fn instance_mut(&mut self, id: InstanceId) -> Option<&mut SoundInstance> {
        let instance = self.instances.get_mut(&id)?;
        self.binding_candidates.insert(id);
        Some(instance)
    }
    pub fn tick_count(&self) -> i32 {
        self.tick_count
    }
    /// `Options.getFinalSoundSourceVolume`.
    pub fn final_source_volume(&self, source: usize) -> f32 {
        if source == MASTER {
            self.source_volumes[MASTER]
        } else {
            self.source_volumes[source] * self.source_volumes[MASTER]
        }
    }
    /// Effective client-mod volume scale for `source` (`MASTER` scales every source).
    pub fn source_scale(&self, source: usize) -> f32 {
        let Some(&scale) = self.scale_by_source.get(source) else {
            return 1.0;
        };
        if source == MASTER {
            scale
        } else {
            scale * self.scale_by_source[MASTER]
        }
    }
    /// `calculateVolume(volume, source)`.
    pub fn calculate_volume(&self, volume: f32, source: usize) -> f32 {
        volume.clamp(0.0, 1.0)
            * self.final_source_volume(source).clamp(0.0, 1.0)
            * self.gain_by_source[source]
            * self.source_scale(source)
    }
    /// `calculatePitch`.
    pub fn calculate_pitch(pitch: f32) -> f32 {
        pitch.clamp(0.5, 2.0)
    }
    fn channel_of(&self, id: InstanceId) -> Option<u64> {
        self.instance_handle.get(&id).copied()
    }
    /// `refreshCategoryVolume`.
    pub fn refresh_category_volume(&mut self, source: usize, backend: &mut impl Backend) {
        if !self.loaded {
            return;
        }
        for (id, handle) in self.instance_to_channel.clone() {
            let Some(instance) = self.instances.get_mut(&id) else {
                continue;
            };
            if source == instance.source || source == MASTER {
                let original_pitch = instance.pitch;
                let Some((base_volume, base_pitch, effects)) = self.playback_parameters(id, false)
                else {
                    self.cancel_playback(id, backend);
                    continue;
                };
                let instance = self.instances.get_mut(&id).expect("present");
                let (v, s) = (instance.volume_with(base_volume), instance.source);
                let pitch_edited = base_pitch.to_bits() != original_pitch.to_bits();
                // Restore a prior edit, but an always-no-op hook samples exactly as before.
                let restore_pitch = self.handles.get(&handle).is_some_and(|h| h.pitch_edited);
                let pitch = (pitch_edited || restore_pitch)
                    .then(|| Self::calculate_pitch(instance.pitch_with(base_pitch)));
                let volume = self.calculate_volume(v, s);
                if let Some(h) = self.handles.get_mut(&handle) {
                    h.pitch_edited = pitch_edited;
                }
                if let Some(c) = self.handles.get(&handle).and_then(handle_channel) {
                    backend.set_volume(c, volume);
                    if let Some(pitch) = pitch {
                        backend.set_pitch(c, pitch);
                    }
                    backend.set_effects(c, effects);
                }
            }
        }
    }
    /// `updateCategoryVolume`.
    pub fn update_category_volume(&mut self, source: usize, gain: f32, backend: &mut impl Backend) {
        self.gain_by_source[source] = gain.clamp(0.0, 1.0);
        self.refresh_category_volume(source, backend);
    }
    pub fn category_gain(&self, source: usize) -> f32 {
        self.gain_by_source[source]
    }
    /// Client-mod volume scale for `source` (`0.0..=1.0`, clamped; `NaN` is ignored),
    /// refreshing any channels already playing. Kept apart from player sliders and
    /// `gain_by_source`; `MASTER` scales every source.
    pub fn set_source_scale(&mut self, source: usize, scale: f32, backend: &mut impl Backend) {
        if scale.is_nan() {
            return;
        }
        let Some(slot) = self.scale_by_source.get_mut(source) else {
            return;
        };
        *slot = scale.clamp(0.0, 1.0);
        self.refresh_category_volume(source, backend);
    }
    /// Live object references used by entity-bound instances, including queued ones.
    pub fn bound_entities(&self) -> Vec<SoundEntity> {
        self.bound_entity_refs().cloned().collect()
    }
    pub(crate) fn bound_entity_refs(&self) -> impl Iterator<Item = &SoundEntity> {
        self.binding_candidates
            .iter()
            .filter_map(|id| self.instances[id].bound_entity.as_ref())
    }
    /// `stop(SoundInstance)`.
    pub fn stop(&mut self, id: InstanceId, backend: &mut impl Backend) {
        if !self.loaded {
            return;
        }
        if let Some(handle) = self.channel_of(id)
            && let Some(c) = self.handles.get(&handle).and_then(handle_channel)
        {
            backend.stop(c);
        }
    }
    /// Where a mod's sound is (`SoundRef::state`). `isActive` alone would not do: an instance
    /// keeps its ended channel until its delete time, 20 ticks after it started. A sound that
    /// repeats after a gap (`looping` with a `delay`) is waiting for its next repeat from the
    /// moment its channel ends: `tick_in_game` queues that repeat at the delete time.
    pub fn mod_sound_state(&self, id: InstanceId) -> mod_api::SoundState {
        use mod_api::SoundState::{Playing, Stopped, Waiting};
        let Some(instance) = self.instances.get(&id) else {
            return Stopped;
        };
        if instance.stopped {
            return Stopped;
        }
        let channel = self.channel_of(id);
        if self.loaded && channel.is_some_and(|handle| !self.handle_stopped(handle)) {
            Playing
        } else if self.queued.iter().any(|(queued, _)| *queued == id)
            || self.queued_tickable.contains(&id)
            || channel.is_none()
            || (instance.looping && instance.delay > 0)
        {
            Waiting
        } else {
            Stopped
        }
    }
    /// A mod's `SoundRef::stop`: `stop`, and for good. A waiting instance leaves the queue and
    /// never starts, and a looping one never repeats; it is gone once its channel ends.
    pub fn stop_for_good(&mut self, id: InstanceId, backend: &mut impl Backend) {
        if let Some(instance) = self.instances.get_mut(&id) {
            instance.stop();
        }
        self.queued.retain(|(queued, _)| *queued != id);
        self.queued_tickable.retain(|queued| *queued != id);
        self.stop(id, backend);
        self.collect(id);
    }
    /// `stopAll`.
    pub fn stop_all(&mut self, backend: &mut impl Backend) {
        if !self.loaded {
            return;
        }
        let ids: Vec<InstanceId> = self.instances.keys().copied().collect();
        self.instance_to_channel.clear();
        self.instance_handle.clear();
        let mut destroy = std::mem::take(&mut self.destroy_scratch);
        destroy.clear();
        for h in self.handles.values_mut() {
            h.stopped = true;
            if let Some(c) = h.channel.take() {
                self.used[usize::from(h.streaming)] -= 1;
                destroy.push(c);
            }
        }
        if !destroy.is_empty() {
            backend.destroy_batch(&destroy);
            destroy.clear();
        }
        self.destroy_scratch = destroy;
        self.handles.clear();
        self.queued.clear();
        self.ticking.clear();
        self.instance_by_source.clear();
        self.delete_time.clear();
        self.queued_tickable.clear();
        self.gain_by_source = [1.0; 11];
        for id in ids {
            self.collect(id);
        }
    }
    /// `stop(Identifier sound, SoundSource source)`.
    pub fn stop_matching(
        &mut self,
        sound: Option<&str>,
        source: Option<usize>,
        backend: &mut impl Backend,
    ) {
        let matches = |engine: &Self, id: InstanceId| {
            sound.is_none_or(|s| engine.instances.get(&id).is_some_and(|i| i.identifier == s))
        };
        if let Some(source) = source {
            let ids: Vec<InstanceId> = self
                .instance_by_source
                .iter()
                .filter(|(s, _)| *s == source)
                .map(|(_, i)| *i)
                .collect();
            for id in ids {
                if matches(self, id) {
                    self.stop(id, backend);
                }
            }
        } else if sound.is_none() {
            self.stop_all(backend);
        } else {
            let ids: Vec<InstanceId> = self.instance_to_channel.iter().map(|(i, _)| *i).collect();
            for id in ids {
                if matches(self, id) {
                    self.stop(id, backend);
                }
            }
        }
    }
    /// `getRange`.
    fn range(relative: bool, attenuation: Attenuation, distance: f32) -> f32 {
        if !relative && attenuation != Attenuation::None {
            distance
        } else {
            f32::INFINITY
        }
    }
    fn notify(&mut self, id: InstanceId, subtitle: Option<String>, distance: f32) {
        let Some(i) = self.instances.get(&id) else {
            return;
        };
        self.notifications.push(Notification {
            identifier: i.identifier.clone(),
            subtitle,
            position: i.position,
            relative: i.relative,
            looping: i.looping,
            range: Self::range(i.relative, i.attenuation, distance),
        });
    }
    /// `AbstractSoundInstance.resolveAndSelectSound`: picks the event's sound
    /// with the instance's random and keeps it with the event; false (and no
    /// sound kept) when the event is not registered or has nothing to play.
    /// A caller that chose the exact sound (the Music page) resolved it
    /// itself, with `sound_except`, and it stands.
    pub fn resolve(&mut self, id: InstanceId) -> bool {
        let Some(instance) = self.instances.get_mut(&id) else {
            return false;
        };
        if instance.chosen && instance.sound.is_some() {
            return true;
        }
        let Some(event) = self.registry.get(&instance.identifier) else {
            instance.event = None;
            instance.sound = None;
            return false;
        };
        match self
            .registry
            .sound(&instance.identifier, &mut instance.random)
        {
            Some(sound) => {
                instance.event = Some(event.subtitle.clone());
                instance.sound = Some(sound);
                true
            }
            None => {
                instance.event = None;
                instance.sound = None;
                false
            }
        }
    }
    /// `play(SoundInstance)`.
    pub fn play(&mut self, id: InstanceId, backend: &mut impl Backend) -> PlayResult {
        let result = self.play_inner(id, backend);
        self.collect(id);
        result
    }
    /// Add and play an instance.
    pub fn play_new(
        &mut self,
        instance: SoundInstance,
        retain: bool,
        backend: &mut impl Backend,
    ) -> (InstanceId, PlayResult) {
        let id = self.add(instance, retain);
        (id, self.play(id, backend))
    }
    fn play_inner(&mut self, id: InstanceId, backend: &mut impl Backend) -> PlayResult {
        if !self.instances.contains_key(&id) || !self.play_sound_allowed(id) || !self.loaded {
            return PlayResult::NotStarted;
        }
        if !self.instances[&id].can_play_sound() {
            return PlayResult::NotStarted;
        }
        if !self.resolve(id) {
            return PlayResult::NotStarted;
        }
        let instance = &self.instances[&id];
        let Some(sound) = instance.sound.clone() else {
            return PlayResult::NotStarted;
        };
        let Some((base_volume, base_pitch, effects)) = self.playback_parameters(id, true) else {
            return PlayResult::NotStarted;
        };
        let instance = self.instances.get_mut(&id).expect("present");
        let instance_volume = instance.volume_with(base_volume);
        let attenuation_distance = sound.attenuation_distance(instance_volume);
        if self.listening {
            let subtitle = instance.event.clone().flatten();
            self.notify(id, subtitle, attenuation_distance);
        }
        let instance = &self.instances[&id];
        let source = instance.source;
        let volume = self.calculate_volume(instance_volume, source);
        let mut silently = false;
        if volume == 0.0 {
            if !instance.can_start_silent && source != MUSIC {
                return PlayResult::NotStarted;
            }
            silently = true;
        }
        // Its source is paused (`pause_source`): only a stream, a loop or a sound of music starts,
        // held below with its channel. Music starts even when a pack doesn't stream it, as vanilla
        // starts music silently at no volume, so the music manager keeps its track. Any other
        // sound doesn't start, as one at no volume doesn't, a mod's tickable one-shot or a note
        // block (on records) too: held, its channel would stay taken until the resume, and rain
        // every few ticks would take them all.
        let lasting = sound.stream || instance.looping || source == MUSIC;
        if !lasting && (self.source_paused(source) || self.all_paused) {
            return PlayResult::NotStarted;
        }
        let position = instance.position;
        let looping = instance.looping && instance.delay <= 0;
        let unmuffled = self.unmuffled.contains(&instance.identifier);
        let streaming = sound.stream;
        let pool = usize::from(streaming);
        // With the `uiSoundReserve` extra, sounds out in the world leave a few static channels free, so a flood of
        // them (a crater's worth of blocks breaking) can't stop the ones played to the listener.
        let positional = !instance.relative && instance.attenuation != Attenuation::None;
        let reserved = if positional && !streaming {
            self.listener_reserve
        } else {
            0
        };
        let channel = if self.used[pool] + reserved >= self.limits[pool] {
            None
        } else {
            backend.create(streaming)
        };
        let Some(channel) = channel else {
            return PlayResult::NotStarted;
        };
        self.used[pool] += 1;
        let handle = self.next_handle;
        self.next_handle += 1;
        self.handles.insert(
            handle,
            Handle {
                channel: Some(channel),
                streaming,
                stopped: false,
                pitch_edited: base_pitch.to_bits() != self.instances[&id].pitch.to_bits(),
            },
        );
        self.delete_time.insert(id, self.tick_count + 20);
        if self.instance_handle.insert(id, handle).is_some() {
            if let Some(entry) = self.instance_to_channel.iter_mut().find(|(i, _)| *i == id) {
                entry.1 = handle;
            }
        } else {
            self.instance_to_channel.push((id, handle));
        }
        if !self.instance_by_source.contains(&(source, id)) {
            self.instance_by_source.push((source, id));
        }
        let instance = self.instances.get_mut(&id).expect("present");
        let pitch = Self::calculate_pitch(instance.pitch_with(base_pitch));
        let (attenuation, relative, tickable) =
            (instance.attenuation, instance.relative, instance.tickable());
        let rising = matches!(instance.ticking, Ticking::Mod { .. });
        backend.configure_channel(
            channel,
            pitch,
            volume,
            (attenuation == Attenuation::Linear).then_some(attenuation_distance),
            looping && !streaming,
            position,
            relative,
            unmuffled,
            effects,
        );
        if rising {
            backend.set_rising(channel);
        }
        // Its source is paused (`pause_source`): it starts paused, keeping its channel, and
        // silently, as at no volume: the music manager shows no Now Playing toast for a track
        // nobody hears.
        let held = self.source_paused(source) || self.all_paused;
        if held {
            backend.hold(channel);
        }
        backend.start(channel, &sound, looping);
        self.notify_source_started(id, channel, streaming);
        if tickable {
            self.ticking.push(id);
        }
        if silently || held {
            PlayResult::StartedSilently
        } else {
            PlayResult::Started
        }
    }
    /// `queueTickingSound`.
    pub fn queue_ticking(&mut self, id: InstanceId) {
        self.queued_tickable.push(id);
    }
    /// `playDelayed`.
    pub fn play_delayed(&mut self, id: InstanceId, delay: i32) {
        let at = self.tick_count + delay;
        if let Some(entry) = self.queued.iter_mut().find(|(i, _)| *i == id) {
            entry.1 = at;
        } else {
            self.queued.push((id, at));
        }
    }
    /// `isActive`.
    pub fn is_active(&self, id: InstanceId) -> bool {
        self.loaded && self.channel_of(id).is_some()
    }
    /// `tick(paused)`, then `ChannelAccess.scheduleTick`.
    pub fn tick(&mut self, paused: bool, ctx: &TickContext, backend: &mut impl Backend) {
        if !paused {
            self.tick_in_game(ctx, backend);
        } else {
            self.tick_music_when_paused();
        }
        self.schedule_tick(backend);
    }
    // Each handle owns one static or streaming channel until schedule_tick marks it stopped.
    fn has_stopped_handles(&self) -> bool {
        self.used[0] + self.used[1] < self.handles.len()
    }
    fn schedule_tick(&mut self, backend: &mut impl Backend) {
        // Each mapping names a distinct handle. Replaying an instance can leave its old
        // handle unmapped, so even a tick with no new completions may need to reclaim it.
        let has_unmapped = self.handles.len() > self.instance_to_channel.len();
        if self.used == [0, 0] && !has_unmapped {
            return;
        }
        let mut live = std::mem::take(&mut self.live_scratch);
        live.clear();
        live.extend(
            self.handles
                .iter()
                .filter_map(|(h, handle)| handle.channel.map(|c| (*h, c))),
        );
        let mut stopped = std::mem::take(&mut self.mapped_scratch);
        stopped.clear();
        if !live.is_empty() {
            backend.filter_stopped(&live, &mut stopped);
        }
        if !stopped.is_empty() {
            let mut destroy = std::mem::take(&mut self.destroy_scratch);
            destroy.clear();
            for h in stopped.drain(..) {
                if let Some(handle) = self.handles.get_mut(&h) {
                    handle.stopped = true;
                    if let Some(c) = handle.channel.take() {
                        self.used[usize::from(handle.streaming)] -= 1;
                        destroy.push(c);
                    }
                }
            }
            if !destroy.is_empty() {
                backend.destroy_batch(&destroy);
                destroy.clear();
            }
            self.destroy_scratch = destroy;
        }
        // Released handles nobody maps any more.
        let mut mapped = stopped;
        if has_unmapped && self.has_stopped_handles() {
            mapped.clear();
            mapped.extend(self.instance_to_channel.iter().map(|(_, h)| *h));
            if mapped.len() > 16 {
                mapped.sort_unstable();
                self.handles.retain(|h, handle| {
                    handle.channel.is_some() || mapped.binary_search(h).is_ok()
                });
            } else {
                self.handles
                    .retain(|h, handle| handle.channel.is_some() || mapped.contains(h));
            }
        }
        self.live_scratch = live;
        self.mapped_scratch = mapped;
    }
    fn handle_stopped(&self, handle: u64) -> bool {
        self.handles.get(&handle).is_none_or(|h| h.stopped)
    }
    fn tick_in_game(&mut self, ctx: &TickContext, backend: &mut impl Backend) {
        self.tick_count += 1;
        if !self.queued_tickable.is_empty() {
            for id in std::mem::take(&mut self.queued_tickable) {
                self.play(id, backend);
            }
        }
        if !self.ticking.is_empty() {
            let mut ticking = std::mem::take(&mut self.ticking_scratch);
            let mut updates = std::mem::take(&mut self.updates_scratch);
            ticking.clear();
            updates.clear();
            ticking.extend(self.ticking.iter().copied());
            for id in ticking.drain(..) {
                let Some(instance) = self.instances.get(&id) else {
                    continue;
                };
                if !instance.can_play_sound() {
                    // SoundEngine still ticks the instance after stopping its channel.
                    self.stop(id, backend);
                }
                let instance = self.instances.get_mut(&id).expect("present");
                instance.tick(ctx);
                if instance.stopped {
                    self.stop(id, backend);
                    continue;
                }
                let Some((base_volume, base_pitch, effects)) = self.playback_parameters(id, false)
                else {
                    self.cancel_playback(id, backend);
                    continue;
                };
                let instance = self.instances.get_mut(&id).expect("present");
                let pitch_edited = base_pitch.to_bits() != instance.pitch.to_bits();
                let (v, source) = (instance.volume_with(base_volume), instance.source);
                let pitch = Self::calculate_pitch(instance.pitch_with(base_pitch));
                let position = instance.position;
                let volume = self.calculate_volume(v, source);
                let Some(handle) = self.channel_of(id) else {
                    continue;
                };
                if let Some(h) = self.handles.get_mut(&handle) {
                    h.pitch_edited = pitch_edited;
                    if let Some(c) = h.channel {
                        updates.push((c, volume, pitch, position, effects));
                    }
                }
                let instance = self.instances.get_mut(&id).expect("present");
                if instance.looping
                    && self.tick_count % 10 == 0
                    && volume > 0.0
                    && self.listening
                    && instance.sound.is_some()
                    && instance.event.is_some()
                {
                    let vol = instance.volume_with(base_volume);
                    let distance = instance
                        .sound
                        .as_ref()
                        .expect("present")
                        .attenuation_distance(vol);
                    let subtitle = instance.event.clone().flatten();
                    self.notify(id, subtitle, distance);
                }
            }
            if !updates.is_empty() {
                backend.update_channels(&updates);
                updates.clear();
            }
            self.ticking_scratch = ticking;
            self.updates_scratch = updates;
        }
        let mut removed = std::mem::take(&mut self.removed_scratch);
        removed.clear();
        if self.has_stopped_handles() {
            let mut index = 0;
            while index < self.instance_to_channel.len() {
                let (id, handle) = self.instance_to_channel[index];
                if self.handle_stopped(handle)
                    && self.delete_time.get(&id).copied().unwrap_or(0) <= self.tick_count
                {
                    if let Some(i) = self.instances.get(&id)
                        && i.looping
                        && i.delay > 0
                    {
                        let at = self.tick_count + i.delay;
                        if let Some(entry) = self.queued.iter_mut().find(|(q, _)| *q == id) {
                            entry.1 = at;
                        } else {
                            self.queued.push((id, at));
                        }
                    }
                    self.instance_to_channel.remove(index);
                    self.instance_handle.remove(&id);
                    self.handles.remove(&handle);
                    self.delete_time.remove(&id);
                    let source = self.instances.get(&id).map(|i| i.source);
                    self.instance_by_source
                        .retain(|e| Some(e.0) != source || e.1 != id);
                    if let Some(p) = self.ticking.iter().position(|t| *t == id) {
                        self.ticking.remove(p);
                    }
                    removed.push(id);
                } else {
                    index += 1;
                }
            }
        }
        let mut index = 0;
        while index < self.queued.len() {
            let (id, at) = self.queued[index];
            if self.tick_count >= at {
                self.queued.remove(index);
                if let Some(i) = self.instances.get_mut(&id)
                    && i.tickable()
                {
                    i.tick(ctx);
                }
                self.play(id, backend);
            } else {
                index += 1;
            }
        }
        for id in removed.drain(..) {
            self.collect(id);
        }
        self.removed_scratch = removed;
    }
    fn tick_music_when_paused(&mut self) {
        if !self.has_stopped_handles() {
            return;
        }
        let mut index = 0;
        while index < self.instance_to_channel.len() {
            let (id, handle) = self.instance_to_channel[index];
            let music = self.instances.get(&id).is_some_and(|i| i.source == MUSIC);
            if music && self.handle_stopped(handle) {
                self.instance_to_channel.remove(index);
                self.instance_handle.remove(&id);
                self.handles.remove(&handle);
                self.delete_time.remove(&id);
                self.instance_by_source
                    .retain(|e| e.0 != MUSIC || e.1 != id);
                self.collect(id);
            } else {
                index += 1;
            }
        }
    }
    /// `pauseAllExcept`.
    pub fn pause_all_except(&mut self, sources: &[usize], backend: &mut impl Backend) {
        self.game_pause = Some(sources.iter().fold(0, |set, &s| set | source_bit(s)));
        if !self.loaded {
            return;
        }
        for (id, handle) in self.instance_to_channel.clone() {
            let source = self.instances.get(&id).map_or(MASTER, |i| i.source);
            if !sources.contains(&source)
                && let Some(c) = self.handles.get(&handle).and_then(handle_channel)
            {
                backend.pause(c);
            }
        }
    }
    /// `resume`, leaving channels paused if a client mod paused all audio (`set_all_paused`)
    /// or paused their source (`pause_source`).
    pub fn resume(&mut self, backend: &mut impl Backend) {
        self.game_pause = None;
        if !self.loaded || self.all_paused {
            return;
        }
        let kept: Vec<u64> = self
            .instance_to_channel
            .iter()
            .filter(|(id, _)| {
                self.instances
                    .get(id)
                    .is_some_and(|i| self.source_paused(i.source))
            })
            .map(|&(_, handle)| handle)
            .collect();
        let channels: Vec<ChannelId> = self
            .handles
            .iter()
            .filter(|(handle, _)| !kept.contains(*handle))
            .filter_map(|(_, h)| handle_channel(h))
            .collect();
        for c in channels {
            backend.unpause(c);
        }
    }
    /// Whether `pause_all_except`'s hold is still on (`resume` lifts it).
    pub fn game_paused(&self) -> bool {
        self.game_pause.is_some()
    }
    /// Whether a client mod paused every sound (`set_all_paused`).
    pub fn all_paused(&self) -> bool {
        self.all_paused
    }
    /// Whether a client mod paused `source` (`pause_source`).
    pub fn source_paused(&self, source: usize) -> bool {
        self.paused_sources & source_bit(source) != 0
    }
    /// Whether `source` is held paused by any pause layer (mod pause-all, per-source pause,
    /// or game pause).
    fn source_held(&self, source: usize) -> bool {
        let bit = source_bit(source);
        self.all_paused
            || (self.paused_sources & bit != 0)
            || self.game_pause.is_some_and(|spared| spared & bit == 0)
    }
    /// A client mod's `set_sounds_paused`: pauses every channel (`paused`), music and UI
    /// included, or resumes those not held by the game's pause or a per-source pause.
    /// Outlasts `stop_all`.
    pub fn set_all_paused(&mut self, paused: bool, backend: &mut impl Backend) {
        if self.all_paused == paused {
            return;
        }
        self.all_paused = paused;
        if !self.loaded {
            return;
        }
        if paused {
            let channels: Vec<ChannelId> =
                self.handles.values().filter_map(handle_channel).collect();
            for c in channels {
                backend.hold(c);
            }
            return;
        }
        let kept: Vec<u64> = self
            .instance_to_channel
            .iter()
            .filter(|(id, _)| {
                self.instances
                    .get(id)
                    .is_some_and(|i| self.source_held(i.source))
            })
            .map(|&(_, handle)| handle)
            .collect();
        let channels: Vec<ChannelId> = self
            .handles
            .iter()
            .filter(|(handle, _)| !kept.contains(*handle))
            .filter_map(|(_, h)| handle_channel(h))
            .collect();
        for c in channels {
            backend.unpause(c);
        }
    }
    /// A client mod's `sound_source_pause`: every channel of `source` pauses (`paused`) or
    /// carries on. One pause per source for the whole client, whichever mod asks: a carry-on
    /// ends it for all. Until the source carries on, a streamed or looping sound of it that
    /// starts, and any sound of music, starts paused (and silently) and keeps its channel, as
    /// one paused while playing does, so it stays `is_active`: the music manager keeps a paused
    /// track as its current one and picks no other (`MusicManager.tick`). Any other sound of it
    /// doesn't start (`play_inner`): held, its channel would never end. Carrying on, each plays
    /// on from where it was, one that started paused from its start; while the game's own pause
    /// (`pause_all_except`) holds the source they wait for the game's `resume`, which in turn
    /// leaves a paused source paused. Only the sounds played on that very source: `MASTER` is
    /// the sounds played on master, as in `stop_matching`. The pause outlasts `stop_all` (a new
    /// level, a device change, a reload).
    pub fn pause_source(&mut self, source: usize, paused: bool, backend: &mut impl Backend) {
        let bit = source_bit(source);
        if paused {
            self.paused_sources |= bit;
        } else {
            self.paused_sources &= !bit;
        }
        let held_elsewhere =
            self.all_paused || self.game_pause.is_some_and(|spared| spared & bit == 0);
        if !self.loaded || (!paused && held_elsewhere) {
            return;
        }
        for (id, handle) in &self.instance_to_channel {
            if self.instances.get(id).map_or(MASTER, |i| i.source) != source {
                continue;
            }
            if let Some(c) = self.handles.get(handle).and_then(handle_channel) {
                if paused {
                    backend.hold(c);
                } else {
                    backend.unpause(c);
                }
            }
        }
    }
    /// Channels in use (static, streaming).
    pub fn used_channels(&self) -> [usize; 2] {
        self.used
    }
    /// The live channel of an instance.
    pub fn channel(&self, id: InstanceId) -> Option<ChannelId> {
        self.channel_of(id)
            .and_then(|h| self.handles.get(&h))
            .and_then(handle_channel)
    }
    /// Instances with a channel, in insertion order.
    pub fn active_instances(&self) -> Vec<InstanceId> {
        self.instance_to_channel.iter().map(|(i, _)| *i).collect()
    }
}
/// The `SoundManager` calls game code makes.
pub trait Sounds {
    fn engine(&mut self) -> &mut SoundEngine;
    /// `SoundManager.play` of a new instance (`retain`: the caller keeps it).
    fn play_instance(&mut self, instance: SoundInstance, retain: bool) -> (InstanceId, PlayResult);
    /// `SoundManager.play` of an instance the caller holds.
    fn play_id(&mut self, id: InstanceId) -> PlayResult;
    /// `SoundManager.stop(SoundInstance)`.
    fn stop_instance(&mut self, id: InstanceId);
    /// `SoundManager.isActive`.
    fn is_active(&mut self, id: InstanceId) -> bool {
        self.engine().is_active(id)
    }
    /// `SoundManager.updateCategoryVolume`.
    fn update_category_volume(&mut self, source: usize, gain: f32);
    /// The caller drops its instance.
    fn release(&mut self, id: InstanceId) {
        self.engine().release(id);
    }
}
/// An engine with its backend.
pub struct Bound<'a, B: Backend> {
    pub engine: &'a mut SoundEngine,
    pub backend: &'a mut B,
}
impl<B: Backend> Sounds for Bound<'_, B> {
    fn engine(&mut self) -> &mut SoundEngine {
        self.engine
    }
    fn play_instance(&mut self, instance: SoundInstance, retain: bool) -> (InstanceId, PlayResult) {
        self.engine.play_new(instance, retain, self.backend)
    }
    fn play_id(&mut self, id: InstanceId) -> PlayResult {
        self.engine.play(id, self.backend)
    }
    fn stop_instance(&mut self, id: InstanceId) {
        self.engine.stop(id, self.backend);
    }
    fn update_category_volume(&mut self, source: usize, gain: f32) {
        self.engine
            .update_category_volume(source, gain, self.backend);
    }
}
#[cfg(any(test, feature = "test-support"))]
pub mod test_backend {
    use super::{Backend, ChannelId};
    use crate::sound_events::Sound;
    use std::collections::HashMap;
    /// Channels that play until stopped.
    #[derive(Default)]
    pub struct Null {
        next: ChannelId,
        pub stopped: HashMap<ChannelId, bool>,
        pub paused: HashMap<ChannelId, bool>,
        pub volume: HashMap<ChannelId, f32>,
        pub pitch: HashMap<ChannelId, f32>,
        pub position: HashMap<ChannelId, [f64; 3]>,
        pub effects: HashMap<ChannelId, mod_api::SoundEffects>,
    }
    impl Backend for Null {
        fn create(&mut self, _streaming: bool) -> Option<ChannelId> {
            self.next += 1;
            self.stopped.insert(self.next, false);
            self.paused.insert(self.next, false);
            Some(self.next)
        }
        fn destroy(&mut self, c: ChannelId) {
            self.stopped.remove(&c);
            self.paused.remove(&c);
        }
        fn set_pitch(&mut self, c: ChannelId, value: f32) {
            self.pitch.insert(c, value);
        }
        fn set_volume(&mut self, c: ChannelId, v: f32) {
            self.volume.insert(c, v);
        }
        fn set_attenuation(&mut self, _: ChannelId, _: Option<f32>) {}
        fn set_looping(&mut self, _: ChannelId, _: bool) {}
        fn set_position(&mut self, c: ChannelId, value: [f64; 3]) {
            self.position.insert(c, value);
        }
        fn set_relative(&mut self, _: ChannelId, _: bool) {}
        fn set_effects(&mut self, c: ChannelId, effects: mod_api::SoundEffects) {
            self.effects.insert(c, effects);
        }
        fn start(&mut self, _: ChannelId, _: &Sound, _: bool) {}
        fn stop(&mut self, c: ChannelId) {
            self.stopped.insert(c, true);
        }
        fn pause(&mut self, c: ChannelId) {
            self.paused.insert(c, true);
        }
        fn unpause(&mut self, c: ChannelId) {
            self.paused.insert(c, false);
        }
        fn stopped(&mut self, c: ChannelId) -> bool {
            self.stopped.get(&c).copied().unwrap_or(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_owned_loop_applies_updates_and_stops_through_the_ordinary_engine() {
        let mut registry = SoundRegistry::default();
        registry.add_file(
            "example",
            br#"{"loop":{"sounds":["machine/loop"]}}"#,
            &|_, _| true,
        );
        let mut engine = SoundEngine::new(registry);
        let mut backend = test_backend::Null::default();
        let mut instance = SoundInstance::new(
            "example:loop",
            4,
            0.1,
            0.5,
            LegacyRandom::new(1),
            true,
            0,
            Attenuation::None,
            [0.0; 3],
            true,
        );
        instance.ticking = Ticking::Native;
        let (id, result) = engine.play_new(instance, true, &mut backend);
        assert_eq!(result, PlayResult::Started);
        let channel = engine.channel(id).unwrap();
        assert_eq!(backend.volume[&channel], 0.1);
        let owned = engine.instance_mut(id).unwrap();
        owned.volume = 0.4;
        owned.pitch = 1.25;
        owned.position = [2.0, 3.0, 4.0];
        engine.tick(true, &TickContext::default(), &mut backend);
        assert_eq!(
            backend.volume[&channel], 0.1,
            "paused world sounds retain channel values"
        );
        assert_eq!(backend.pitch[&channel], 0.5);
        assert_eq!(backend.position[&channel], [0.0; 3]);
        engine.tick(false, &TickContext::default(), &mut backend);
        assert_eq!(backend.volume[&channel], 0.4);
        assert_eq!(backend.pitch[&channel], 1.25);
        assert_eq!(backend.position[&channel], [2.0, 3.0, 4.0]);
        let owned = engine.instance(id).unwrap();
        assert_eq!((owned.pitch, owned.position), (1.25, [2.0, 3.0, 4.0]));
        let replacement = owned.clone();
        assert!(engine.is_active(id));
        engine.stop(id, &mut backend);
        assert_eq!(backend.stopped.get(&channel), Some(&true));
        engine.tick(false, &TickContext::default(), &mut backend);
        engine.release(id);
        for _ in 0..20 {
            engine.tick(false, &TickContext::default(), &mut backend);
        }
        assert!(engine.instance(id).is_none());
        assert!(!engine.is_active(id));
        assert!(!backend.stopped.contains_key(&channel));

        let (id, result) = engine.play_new(replacement, true, &mut backend);
        assert_eq!(result, PlayResult::Started);
        engine.stop_all(&mut backend);
        assert!(!engine.is_active(id));
        assert!(backend.stopped.is_empty());
        assert!(engine.instance(id).is_some(), "the owner still retains it");
        engine.release(id);
        assert!(engine.instance(id).is_none());
        assert_eq!(engine.census()["playing"], 0);
        assert_eq!(engine.census()["ticking"], 0);
        assert_eq!(engine.census()["handles"], 0);
    }

    #[test]
    fn happy_ghast_riding_sound_follows_the_ghast_speed() {
        let ghast = RiddenSound {
            id: 7,
            speed: 0.1,
            silent: false,
            underwater: false,
        };
        let mut s = SoundInstance::riding_happy_ghast(&ghast, crate::random_source::create());
        assert_eq!(s.volume, 0.0);
        let mut ctx = TickContext {
            ridden: Some(ghast),
            ..TickContext::default()
        };
        // 5 * clampedLerp(speed, 0, 1).
        s.tick(&ctx);
        assert!((s.volume - 0.5).abs() < 1e-6, "{}", s.volume);
        ctx.ridden = Some(RiddenSound {
            speed: 3.0,
            ..ghast
        });
        s.tick(&ctx);
        assert_eq!(s.volume, 5.0);
        ctx.ridden = Some(RiddenSound {
            speed: 0.005,
            ..ghast
        });
        s.tick(&ctx);
        assert_eq!(s.volume, 0.0);
        // Under water the ghast's sound is not the underwater one.
        ctx.ridden = Some(RiddenSound {
            underwater: true,
            ..ghast
        });
        s.tick(&ctx);
        assert_eq!(s.volume, 0.0);
        assert!(!s.stopped);
        // Off the ghast, it stops.
        ctx.ridden = None;
        s.tick(&ctx);
        assert!(s.stopped);
    }

    #[test]
    fn sniffer_digging_sound_follows_the_sniffer_and_stops() {
        let sniffer = MobSound {
            id: 3,
            position: [10.0, 64.0, -5.0],
            speed: 0.0,
            baby: false,
            angry: false,
            silent: false,
            attack_scale: 0.0,
            sniffer_digging: true,
        };
        let mut s = SoundInstance::sniffer(3, crate::random_source::create());
        assert_eq!(s.position, [0.0; 3]);
        assert!(!s.looping);
        let mut ctx = TickContext {
            mobs: vec![sniffer],
            ..TickContext::default()
        };
        s.tick(&ctx);
        assert_eq!(s.position, [10.0, 64.0, -5.0]);
        assert!(!s.stopped);
        // A target, a state other than digging or searching: stop.
        ctx.mobs[0].sniffer_digging = false;
        s.tick(&ctx);
        assert!(s.stopped);
        // Removed (missing): stop.
        let mut s = SoundInstance::sniffer(3, crate::random_source::create());
        ctx.mobs.clear();
        s.tick(&ctx);
        assert!(s.stopped);
    }

    #[test]
    fn nautilus_riding_sound_plays_only_under_water() {
        let nautilus = RiddenSound {
            id: 9,
            speed: 0.2,
            silent: false,
            underwater: true,
        };
        let mut s =
            SoundInstance::riding_nautilus(&nautilus, false, crate::random_source::create());
        let mut ctx = TickContext {
            ridden: Some(nautilus),
            ..TickContext::default()
        };
        s.tick(&ctx);
        assert!((s.volume - 1.0).abs() < 1e-6, "{}", s.volume);
        ctx.ridden = Some(RiddenSound {
            underwater: false,
            ..nautilus
        });
        s.tick(&ctx);
        assert_eq!(s.volume, 0.0);
        assert!(!s.stopped);
    }
    /// `AbstractSoundInstance.resolveAndSelectSound` picks the sound again each time an
    /// instance plays (a replayed instance can land on another variant, with
    /// its own volume); only a sound the caller chose stays.
    #[test]
    fn an_instance_resolves_again_at_each_play_unless_its_sound_was_chosen() {
        let mut registry = SoundRegistry::default();
        registry.add_file(
            "minecraft",
            br#"{"block.note": {"sounds": ["note/a", {"name": "note/b", "volume": 0.4}]}}"#,
            &|_, _| true,
        );
        let picks = |chosen: bool| {
            let mut engine = SoundEngine::new(registry.clone());
            let mut instance =
                SoundInstance::for_ui("minecraft:block.note", 1.0, 1.0, LegacyRandom::new(3));
            if chosen {
                instance.sound = registry.sound("minecraft:block.note", &mut LegacyRandom::new(3));
                instance.event = Some(None);
                instance.chosen = true;
            }
            let id = engine.add(instance, true);
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..64 {
                engine.resolve(id);
                seen.insert(
                    engine.instances[&id]
                        .sound
                        .as_ref()
                        .unwrap()
                        .location
                        .clone(),
                );
            }
            seen.len()
        };
        assert_eq!(picks(false), 2, "both variants come up across plays");
        assert_eq!(picks(true), 1, "the chosen sound is kept");
    }
    #[test]
    fn world_sounds_leave_channels_for_the_listener_only_with_the_extra() {
        use test_backend::Null;
        let mut registry = SoundRegistry::default();
        registry.add_file(
            "minecraft",
            br#"{"block.stone.break": {"sounds": ["dig/stone1"]},
                 "ui.button.click": {"sounds": ["random/click"]}}"#,
            &|_, _| true,
        );
        let random = || LegacyRandom::new(0);
        let block = |i: usize| {
            let at = [i as f64, 64.0, 0.0];
            let source = crate::settings::sound_source("minecraft:block.stone.break");
            SoundInstance::at(
                "minecraft:block.stone.break",
                source,
                1.0,
                1.0,
                random(),
                at,
            )
        };
        let click = || SoundInstance::for_ui("minecraft:ui.button.click", 1.0, 0.25, random());
        for reserve in [0, HEARD_RESERVE] {
            let mut engine = SoundEngine::new(registry.clone());
            engine.listener_reserve = reserve;
            let mut backend = Null::default();
            // Positional sounds take the static channels the reserve leaves; then their plays fail.
            let started = (0..STATIC_CHANNELS)
                .filter(|&i| {
                    engine.play_new(block(i), false, &mut backend).1 == PlayResult::Started
                })
                .count();
            assert_eq!(started, STATIC_CHANNELS - reserve);
            let heard = engine.play_new(click(), false, &mut backend).1;
            assert_eq!(
                heard == PlayResult::Started,
                reserve > 0,
                "reserve {reserve}"
            );
        }
    }
    #[test]
    fn minecart_sound_volume_scales_with_speed_and_silences_when_stopped() {
        let cart = CartSound {
            id: 42,
            position: [10.0, 64.0, 5.0],
            speed: 0.0,
        };
        let mut s = SoundInstance::minecart(&cart, crate::random_source::create());
        assert!(s.can_start_silent);
        assert_eq!(s.volume, 0.0);

        // Stationary cart has volume 0.
        let mut ctx = TickContext {
            carts: vec![cart],
            ..TickContext::default()
        };
        s.tick(&ctx);
        assert_eq!(s.volume, 0.0);
        assert!(!s.stopped);

        // Moving cart scales volume with clamp(speed, 0, 0.5) * 0.7.
        ctx.carts[0].speed = 0.2;
        s.tick(&ctx);
        assert!((s.volume - 0.2 * 0.7).abs() < 1e-6, "volume: {}", s.volume);

        ctx.carts[0].speed = 1.0;
        s.tick(&ctx);
        assert!((s.volume - 0.5 * 0.7).abs() < 1e-6, "volume: {}", s.volume);

        // Frozen clock silences cart.
        ctx.frozen = true;
        s.tick(&ctx);
        assert_eq!(s.volume, 0.0);
        ctx.frozen = false;

        // Removing cart stops the instance.
        ctx.carts.clear();
        s.tick(&ctx);
        assert!(s.stopped);
    }
    #[test]
    fn riding_minecart_sound_scales_with_speed_and_switches_underwater() {
        let cart = CartSound {
            id: 99,
            position: [0.0, 60.0, 0.0],
            speed: 0.4,
        };
        let mut surface =
            SoundInstance::riding_minecart(&cart, false, crate::random_source::create());
        let mut underwater =
            SoundInstance::riding_minecart(&cart, true, crate::random_source::create());

        let mut ctx = TickContext {
            vehicle: Some(99),
            carts: vec![cart],
            ..TickContext::default()
        };

        // Surface riding active on surface.
        surface.tick(&ctx);
        underwater.tick(&ctx);
        assert!(
            (surface.volume - 0.4 * 0.75).abs() < 1e-6,
            "{}",
            surface.volume
        );
        assert_eq!(underwater.volume, 0.0);

        // Submerged player switches active sound.
        ctx.player_underwater = true;
        surface.tick(&ctx);
        underwater.tick(&ctx);
        assert_eq!(surface.volume, 0.0);
        assert!(
            (underwater.volume - 0.4 * 0.75).abs() < 1e-6,
            "{}",
            underwater.volume
        );

        // Dismounting stops both instances.
        ctx.vehicle = None;
        surface.tick(&ctx);
        underwater.tick(&ctx);
        assert!(surface.stopped);
        assert!(underwater.stopped);
    }
}

#[cfg(test)]
mod entity_bound_tests {
    use super::*;
    fn instance(entity: SoundEntity) -> SoundInstance {
        SoundInstance::entity_bound(
            "minecraft:entity.allay.item_given",
            NEUTRAL,
            0.7,
            1.2,
            LegacyRandom::new(42),
            entity,
        )
    }
    #[test]
    fn removal_reaches_each_binding_and_reload_keeps_only_retained_targets() {
        let root = horizon_assets::resource_source::ResourceSource::indexed(Default::default());
        let mut audio = crate::audio::Audio::silent(&root);
        audio.engine.loaded = true;
        let a = SoundEntity::new(7, [1.0; 3], false);
        let b = SoundEntity::new(7, [2.0; 3], false);
        let other = SoundEntity::new(8, [3.0; 3], false);
        let retained = audio.engine.add(instance(a.clone()), true);
        let delayed = audio.engine.add(instance(b.clone()), false);
        audio.engine.play_delayed(delayed, 10);
        let queued = audio.engine.add(instance(other.clone()), false);
        audio.engine.queue_ticking(queued);
        assert_eq!(audio.engine.bound_entities().len(), 3);
        audio.remove_sound_entity(7);
        assert!(a.state().removed && b.state().removed);
        assert!(!other.state().removed);

        audio.reload_with(&root, SoundRegistry::default());
        let remaining = audio.engine.bound_entities();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].state().position, [1.0; 3]);
        audio.engine.release(retained);
        assert!(audio.engine.bound_entities().is_empty());
    }

    #[test]
    fn replacing_an_instance_observes_its_current_binding() {
        let mut engine = SoundEngine::new(SoundRegistry::default());
        let ui = || SoundInstance::for_ui("example:click", 1.0, 1.0, LegacyRandom::new(1));
        let id = engine.add(ui(), true);
        *engine.instance_mut(id).unwrap() = instance(SoundEntity::new(7, [0.0; 3], false));
        assert_eq!(engine.bound_entities()[0].id, 7);
        *engine.instance_mut(id).unwrap() = ui();
        assert!(engine.bound_entities().is_empty());
    }

    #[test]
    fn an_entity_bound_sound_tracks_float_positions_and_stops_before_the_removed_position() {
        let entity = SoundEntity::new(7, [0.123456789, 64.123456789, -3.123456789], false);
        let mut sound = instance(entity.clone());
        assert_eq!(sound.position[0].to_bits(), 0x3fbf9add40000000);
        entity.update(SoundEntityState {
            position: [0.248456789, 65.25, -3.623456789],
            silent: false,
            removed: false,
        });
        sound.tick(&TickContext::default());
        assert_eq!(sound.position[0].to_bits(), 0x3fcfcd6ea0000000);
        let last = sound.position;
        entity.update(SoundEntityState {
            position: [100.0; 3],
            silent: false,
            removed: true,
        });
        sound.tick(&TickContext::default());
        assert!(sound.stopped);
        assert_eq!(sound.position, last);
    }
    #[test]
    fn silence_is_read_from_the_entity_including_before_a_replay() {
        let entity = SoundEntity::new(7, [0.0; 3], true);
        let sound = instance(entity.clone());
        assert!(!sound.can_play_sound());
        entity.update(SoundEntityState {
            position: [0.0; 3],
            silent: false,
            removed: false,
        });
        assert!(sound.can_play_sound());
    }
    #[test]
    fn reusing_a_network_id_does_not_retarget_an_old_sound() {
        let old = SoundEntity::new(7, [0.0; 3], false);
        let mut sound = instance(old.clone());
        old.update(SoundEntityState {
            position: [0.0; 3],
            silent: false,
            removed: true,
        });
        let replacement = SoundEntity::new(7, [10.0; 3], false);
        sound.tick(&TickContext::default());
        assert!(sound.stopped);
        assert_ne!(sound.position, replacement.state().position);
    }
}

#[cfg(test)]
#[path = "sound_engine/playback_tests.rs"]
mod playback_tests;
