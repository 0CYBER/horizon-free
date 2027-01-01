//! Sounds and particles in a level for native server mods, through a
//! `LevelRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387).
//! Every player in range hears or sees them, as `ServerLevel.playSound` and
//! `sendParticles` send them. They return false on a client, for a handle of
//! an earlier open, or for arguments the network can't carry.
use super::native_hooks::{mod_particles_ok, mod_sound_ok};
use super::native_server::PlayerRead;
use super::{Game, commands::Target, creatures::NativeSound, lan_particles::QueuedParticle};
use horizon_client::particles::ParticleOptions;
use horizon_core::random::RandomSource;
use horizon_world::registry::BlockStateId;
use mod_api::{LevelRef, PlayerRef, SoundSource};
use std::sync::Arc;

/// The most positions one `level_send_particles_at` call takes.
pub(super) const MAX_PARTICLE_POSITIONS: usize = 4096;

/// Optional audience exclusion and entity binding for [`Game::native_queue_sound`].
#[derive(Clone, Copy, Default)]
pub(super) struct SoundBinding {
    pub(super) except: Option<u32>,
    pub(super) entity: Option<i32>,
}

struct ParticleSpec<'a> {
    options: &'a ParticleOptions,
    state: Option<BlockStateId>,
    spread: [f64; 3],
    speed: f64,
    count: i32,
    force: bool,
}

/// A validated server-side level effect queued through [`Game::emit_level_effect`]:
/// published immediately outside a transaction, or at root commit in call order inside one.
pub(in crate::game) enum PendingLevelEffect {
    Sound {
        dimension: &'static str,
        sound: String,
        at: [f64; 3],
        source: i32,
        volume: f32,
        pitch: f32,
        except: Option<u32>,
        entity: Option<i32>,
        seed: Option<i64>,
    },
    Particles(Vec<QueuedParticle>),
    LevelEvent {
        id: i32,
        pos: [i32; 3],
        data: i32,
    },
    GlobalLevelEvent {
        id: i32,
        pos: [i32; 3],
        data: i32,
    },
    EntityEvent {
        entity_id: i32,
        event: i8,
        at: [f64; 3],
    },
    PlayerSound {
        target: PlayerRef,
        sound: String,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        source: usize,
    },
    PlayerStopSound {
        target: Target,
        sound: Option<String>,
        source: Option<usize>,
    },
}

impl Game<'_> {
    /// Queues a validated server-side level effect: publishes immediately outside a
    /// transaction, or defers to root commit in call order inside an open transaction.
    pub(in crate::game) fn emit_level_effect(&mut self, effect: PendingLevelEffect) {
        self.after_commit(super::transactions::After::LevelEffect(Box::new(effect)));
    }
    /// Publishes a previously validated [`PendingLevelEffect`].
    pub(in crate::game) fn publish_level_effect(&mut self, effect: PendingLevelEffect) {
        match effect {
            PendingLevelEffect::Sound {
                dimension,
                sound,
                at,
                source,
                volume,
                pitch,
                except,
                entity,
                seed,
            } => {
                // `Level.playSound` draws `soundSeedGenerator.nextLong` when
                // published; `Level.playSeededSound` uses the given seed
                // without moving the stream. Without a host nothing can be
                // sent, as the flush already did.
                let seed = match seed {
                    Some(seed) => seed,
                    None => {
                        let Some(seed) = self.lan.as_ref().map(|host| host.hub.next_sound_seed())
                        else {
                            return;
                        };
                        seed
                    }
                };
                self.creatures.lan_sounds.push(NativeSound {
                    dimension,
                    sound,
                    at,
                    source,
                    volume,
                    pitch,
                    seed,
                    except,
                    entity,
                });
            }
            PendingLevelEffect::Particles(particles) => {
                self.creatures.lan_particles.extend(particles);
            }
            PendingLevelEffect::LevelEvent { id, pos, data } => {
                self.level_event_at(id, pos, data);
            }
            PendingLevelEffect::GlobalLevelEvent { id, pos, data } => {
                self.global_level_event(id, pos, data);
            }
            PendingLevelEffect::EntityEvent {
                entity_id,
                event,
                at,
            } => {
                self.lan_entity_event(entity_id, event, at);
            }
            PendingLevelEffect::PlayerSound {
                target,
                sound,
                at,
                volume,
                pitch,
                source,
            } => {
                // A transaction can outlive a guest's acting turn. Resolve the listener
                // now so the old Target::Player cannot play the cue for the next actor.
                let Some(target) = self.native_player_sound_target(target) else {
                    return;
                };
                let seed = self.world.random.next_long();
                self.play_sound_to(target, &sound, at, volume, pitch, source, seed);
            }
            PendingLevelEffect::PlayerStopSound {
                target,
                sound,
                source,
            } => {
                self.stop_sound_for(&[target], sound.as_deref(), source);
            }
        }
    }
    /// The level's dimension id, for a handle of this open on the server.
    fn native_level_dimension(&self, level: LevelRef) -> Option<&'static str> {
        self.native_level_world(level)?;
        Some(level.dimension_id())
    }
    /// Draws the next seed from the server's sound-seed stream without playing
    /// a sound (`Level.soundSeedGenerator.nextLong()`).
    pub(super) fn level_next_sound_seed(&mut self, level: LevelRef) -> Option<i64> {
        self.native_level_dimension(level)?;
        Some(self.lan.as_ref()?.hub.next_sound_seed())
    }
    /// Plays sound event `sound` at `at` for the players in this level
    /// within range (16 blocks, times the volume above 1), as
    /// `ServerLevel.playSound(null, ...)` does, under `source`'s volume
    /// slider. A `minecraft:` event must be registered; a mod's goes by name
    /// and is heard where its resources define it. True means queued, not
    /// heard.
    pub(super) fn level_play_sound(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        self.native_queue_sound(
            level,
            sound,
            at,
            source,
            volume,
            pitch,
            SoundBinding::default(),
            None,
        )
    }
    /// Plays sound event `sound` at `at` with an explicit `seed`, leaving out
    /// `except` if given (`ServerLevel.playSeededSound(except, x, y, z, ...)`).
    /// Does not advance the sound-seed stream.
    pub(super) fn level_play_seeded_sound(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
        seed: i64,
    ) -> bool {
        let Ok(except) = self.native_sound_except(except) else {
            return false;
        };
        self.native_queue_sound(
            level,
            sound,
            at,
            source,
            volume,
            pitch,
            SoundBinding {
                except,
                entity: None,
            },
            Some(seed),
        )
    }
    /// `level_play_sound`, leaving `except`'s player's client out, as
    /// `ServerLevel.playSound(except, ...)` does: a fake player has no client
    /// and leaves no one out; a stale handle queues nothing and returns
    /// `false`.
    pub(super) fn level_play_sound_except(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
    ) -> bool {
        let except = match except {
            None => None,
            Some(player) => match self.player_handle_read(player) {
                None => return false,
                Some(PlayerRead::Acting { .. }) => {
                    (!self.lan_acting_fake).then_some(self.lan_acting).flatten()
                }
                Some(PlayerRead::Guest(guest)) => (!guest.is_fake()).then_some(guest.conn),
            },
        };
        self.native_queue_sound(
            level,
            sound,
            at,
            source,
            volume,
            pitch,
            SoundBinding {
                except,
                entity: None,
            },
            None,
        )
    }
    /// `level_play_sound`, leaving out `binding.except` (`Level.playSound(except, ...)`)
    /// and optionally bound to `binding.entity`, drawing from the sound-seed
    /// stream only when `seed` is `None` (`Level.playSeededSound` passes one):
    /// false when it can't be sent.
    pub(super) fn native_queue_sound(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
        binding: SoundBinding,
        seed: Option<i64>,
    ) -> bool {
        let Some(dimension) = self.native_level_dimension(level) else {
            return false;
        };
        if !mod_sound_ok(sound, at, source.index(), volume, pitch)
            || !self.native_sound_known(sound)
            || self.lan.is_none()
        {
            return false;
        }
        self.emit_level_effect(PendingLevelEffect::Sound {
            dimension,
            sound: sound.to_owned(),
            at,
            source: source.index() as i32,
            volume,
            pitch,
            except: binding.except,
            entity: binding.entity,
            seed,
        });
        true
    }
    fn queue_level_particles(
        &mut self,
        level: LevelRef,
        at: [f64; 3],
        spec: ParticleSpec<'_>,
    ) -> bool {
        let Some(dimension) = self.native_level_dimension(level) else {
            return false;
        };
        let registry = &self.pack.assets.registry;
        let state_ok = |id| registry.state(id).is_some();
        if !mod_particles_ok(
            spec.options,
            spec.state,
            state_ok,
            at,
            spec.spread,
            spec.speed,
        ) {
            return false;
        }
        self.emit_level_effect(PendingLevelEffect::Particles(vec![QueuedParticle {
            dimension,
            options: spec.options.clone().into(),
            state: spec.state,
            at,
            spread: spec.spread,
            speed: [spec.speed; 3],
            count: spec.count,
            randomization: 0,
            force: spec.force,
        }]));
        true
    }
    /// `level_send_particles` with `ServerLevel.sendParticles`' `force`: the same request
    /// and answer, sent to the players within 512 blocks and drawn whatever their particle
    /// setting.
    pub(super) fn level_send_particles_forced(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        state: Option<BlockStateId>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        self.queue_level_particles(
            level,
            at,
            ParticleSpec {
                options,
                state,
                spread,
                speed,
                count,
                force: true,
            },
        )
    }
    /// Sends `count` particles around `at` to the players in this level
    /// within 32 blocks, as `ServerLevel.sendParticles` does: each offset is
    /// a Gaussian times `spread`, and `speed` scales their motion (a zero
    /// count sends one particle moving along `spread`). Block particle types
    /// need `state`; item, trail and vibration particles need their option
    /// fields (a validated stack, a target, a destination).
    /// True means queued, not drawn.
    pub(super) fn level_send_particles(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        state: Option<BlockStateId>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        self.queue_level_particles(
            level,
            at,
            ParticleSpec {
                options,
                state,
                spread,
                speed,
                count,
                force: false,
            },
        )
    }
    /// `level_send_particles` for a mod's own particle type with four numbers of its own
    /// (`ParticleOptions::data`): a provider reads them as `ModParticle::state` when the
    /// particle spawns. False for any other type and for a non-finite number.
    pub(super) fn level_send_particles_data(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        data: [f32; 4],
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        if options.mod_particle.is_none() || !data.into_iter().all(f32::is_finite) {
            return false;
        }
        let options = ParticleOptions {
            data,
            ..options.clone()
        };
        self.level_send_particles(level, &options, None, at, spread, speed, count)
    }
    /// `level_send_particles` around each of `positions`, in order, in one call: all of
    /// them are queued or none, if any would be refused. Each is still a request of its own,
    /// sharing one copy of `options`. More than `MAX_PARTICLE_POSITIONS` is refused.
    pub(super) fn level_send_particles_at(
        &mut self,
        level: LevelRef,
        options: &ParticleOptions,
        state: Option<BlockStateId>,
        positions: &[[f64; 3]],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        let Some(dimension) = self.native_level_dimension(level) else {
            return false;
        };
        if positions.len() > MAX_PARTICLE_POSITIONS {
            return false;
        }
        let registry = &self.pack.assets.registry;
        let state_ok = |id| registry.state(id).is_some();
        if !positions
            .iter()
            .all(|&at| mod_particles_ok(options, state, state_ok, at, spread, speed))
        {
            return false;
        }
        if positions.is_empty() {
            return true;
        }
        let options = Arc::new(options.clone());
        let queued = positions
            .iter()
            .map(|&at| QueuedParticle {
                dimension,
                options: Arc::clone(&options),
                state,
                at,
                spread,
                speed: [speed; 3],
                count,
                randomization: 0,
                force: false,
            })
            .collect();
        self.emit_level_effect(PendingLevelEffect::Particles(queued));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::particles::ParticleType;

    fn queued_options(game: &Game<'_>, i: usize) -> Arc<ParticleOptions> {
        Arc::clone(&game.creatures.lan_particles[i].options)
    }

    /// Every position is queued, in order, or none is.
    #[test]
    #[ignore = "daily"]
    fn particles_at_queues_every_position_or_none() {
        let mut resources = None;
        let mut game = super::super::native_machines::tests::server_game(&mut resources);
        game.native_lifecycle_open_started();
        let level = game.level("minecraft:overworld").expect("a level");
        let flame = ParticleOptions::simple(ParticleType::Flame);
        let at = [[0.0, 64.0, 0.0], [1.5, 65.0, -2.0], [3.0, 66.0, 4.0]];
        let send = |game: &mut Game<'_>, positions: &[[f64; 3]]| {
            game.level_send_particles_at(level, &flame, None, positions, [0.1; 3], 0.5, 3)
        };
        assert!(send(&mut game, &at));
        let queued = &game.creatures.lan_particles;
        assert_eq!(queued.iter().map(|q| q.at).collect::<Vec<_>>(), at);
        assert!(queued.iter().all(|q| q.count == 3 && q.speed == [0.5; 3]));
        let bad = [at[0], [f64::NAN, 64.0, 0.0]];
        assert!(!send(&mut game, &bad));
        assert_eq!(game.creatures.lan_particles.len(), 3);
        // A block particle needs a state.
        let block = ParticleOptions::simple(ParticleType::Block);
        assert!(!game.level_send_particles_at(level, &block, None, &at, [0.0; 3], 0.0, 1));
        assert_eq!(game.creatures.lan_particles.len(), 3);
        assert!(send(&mut game, &[]));
        assert_eq!(game.creatures.lan_particles.len(), 3);
        // The requests share one copy of the options, and a batch over the cap is refused
        // whole.
        assert!(Arc::ptr_eq(
            &queued_options(&game, 0),
            &queued_options(&game, 2)
        ));
        let full = vec![[0.0, 64.0, 0.0]; MAX_PARTICLE_POSITIONS];
        assert!(send(&mut game, &full));
        assert_eq!(
            game.creatures.lan_particles.len(),
            3 + MAX_PARTICLE_POSITIONS
        );
        let over = vec![[0.0, 64.0, 0.0]; MAX_PARTICLE_POSITIONS + 1];
        assert!(!send(&mut game, &over));
        assert_eq!(
            game.creatures.lan_particles.len(),
            3 + MAX_PARTICLE_POSITIONS
        );
        drop(game);
        drop(resources);
        assert_level_sound_waits_for_commit_and_discards_on_rollback();
        assert_level_effects_defer_inside_transactions_and_publish_in_call_order();
    }

    #[test]
    fn level_effects_preserve_call_order_across_nested_commit_and_drop_on_abort() {
        use super::super::transactions::{After, Level};

        let event = |id| {
            After::LevelEffect(Box::new(PendingLevelEffect::LevelEvent {
                id,
                pos: [0, 64, 0],
                data: 0,
            }))
        };
        let ids = |level: &Level| -> Vec<i32> {
            level
                .after
                .iter()
                .map(|after| match after {
                    After::LevelEffect(effect) => match effect.as_ref() {
                        PendingLevelEffect::LevelEvent { id, .. } => *id,
                        _ => unreachable!("only `LevelEvent` is queued here"),
                    },
                    _ => unreachable!("only `LevelEffect` is queued here"),
                })
                .collect()
        };

        let mut outer = Level::default();
        outer.after.push(event(1001));

        // Committed child merges its queued effects in call order.
        let mut committed_child = Level::default();
        committed_child.after.push(event(1002));
        committed_child.after.push(event(1003));
        outer.after.extend(committed_child.after);

        // Aborted child clears its queued effects and never reaches the parent.
        let mut aborted_child = Level::default();
        aborted_child.after.push(event(1004));
        aborted_child.after.clear();

        outer.after.push(event(1005));
        assert_eq!(ids(&outer), [1001, 1002, 1003, 1005]);
    }

    fn host_lan(game: &mut Game<'_>) {
        use super::super::lan::LanSettings;
        use horizon_client::lan::{NetConfig, hub::HubConfig};
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 4)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 4,
            integrated: true,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        };
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        game.lan_host(settings, net, config).unwrap();
    }

    fn assert_level_sound_waits_for_commit_and_discards_on_rollback() {
        use mod_api::{HostTransaction, ServerHost};

        super::super::native_entity_refs::tests::with_game(|game| {
            host_lan(game);
            let level = game.level("minecraft:overworld").expect("a level");
            let at = [1.5, 64.0, 2.5];

            // Outside a transaction, play_sound queues immediately.
            assert!(game.level_play_sound(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                1.0,
            ));
            assert_eq!(game.creatures.lan_sounds.len(), 1);
            let seed_after_outside = game.creatures.lan_sounds[0].seed;
            game.creatures.lan_sounds.clear();

            // Inside a rolled-back transaction, valid calls return true, invalid calls still
            // return false, nothing is queued, and the sound seed generator does not advance.
            let aborted: Result<(), ()> = (game as &mut dyn ServerHost).transaction(|host, _| {
                assert!(level.play_sound(
                    host,
                    "minecraft:block.anvil.land",
                    at,
                    SoundSource::Blocks,
                    1.0,
                    1.0,
                ));
                assert!(!level.play_sound(
                    host,
                    "minecraft:block.anvil.land",
                    at,
                    SoundSource::Blocks,
                    1.0,
                    f32::NAN,
                ));
                Err(())
            });
            assert!(aborted.is_err());
            assert!(game.creatures.lan_sounds.is_empty());

            // Nested commit/abort: outer 1, committed inner 2, aborted inner 3, outer 4.
            let seal = game.transaction_open();
            assert!(game.level_play_sound(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                0.5,
            ));
            let inner_ok = game.transaction_open();
            assert!(game.level_play_sound(
                level,
                "minecraft:block.anvil.land",
                at,
                SoundSource::Blocks,
                1.0,
                0.75,
            ));
            game.transaction_close(&inner_ok, true);
            // Still buffered until the root transaction commits.
            assert!(game.creatures.lan_sounds.is_empty());

            let inner_abort = game.transaction_open();
            assert!(game.level_play_sound(
                level,
                "minecraft:entity.cow.ambient",
                at,
                SoundSource::Neutral,
                1.0,
                1.0,
            ));
            game.transaction_close(&inner_abort, false);

            assert!(game.level_play_sound(
                level,
                "minecraft:entity.player.burp",
                at,
                SoundSource::Players,
                1.0,
                1.25,
            ));
            assert!(game.creatures.lan_sounds.is_empty());

            game.transaction_close(&seal, true);
            let names: Vec<&str> = game
                .creatures
                .lan_sounds
                .iter()
                .map(|s| s.sound.as_str())
                .collect();
            assert_eq!(
                names,
                [
                    "minecraft:block.bell.use",
                    "minecraft:block.anvil.land",
                    "minecraft:entity.player.burp",
                ]
            );
            assert_ne!(game.creatures.lan_sounds[0].seed, seed_after_outside);
        });
    }

    fn assert_level_effects_defer_inside_transactions_and_publish_in_call_order() {
        use super::super::native_sound_refs::tests::{guest, packets};
        use horizon_client::gamerules::Value as RuleValue;
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;
        use horizon_protocol::packets::play::Clientbound;

        super::super::native_entity_refs::tests::with_game(|game| {
            host_lan(game);
            game.audio.capture = Some(Vec::new());
            let (g, rx) = guest(21, 21, [1.0, 64.0, 2.0]);
            game.lan.as_mut().unwrap().hub.guests.push(g);
            let player = game.player(21).unwrap();
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs
                .push(Mob::new(10, kind, Vec3::new(1.5, 64.0, 2.5), 0.0));
            let cow = game.entity(10).unwrap();
            let level = game.level("minecraft:overworld").expect("a level");
            let flame = ParticleOptions::simple(ParticleType::Flame);
            let smoke = ParticleOptions::simple(ParticleType::Smoke);
            let at = [1.5, 64.0, 2.5];

            // Snapshot RNG before an aborted transaction containing every effect kind.
            let mut expected_rng = (*game.world.random).clone();
            let abort_seal = game.transaction_open();
            assert!(game.level_play_sound(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                1.0,
            ));
            assert!(game.entity_play_sound(cow, "minecraft:entity.cow.ambient", 0.5, 1.5));
            assert!(game.entity_play_bound_sound(
                cow,
                "minecraft:entity.cow.hurt",
                SoundSource::Neutral,
                1.0,
                1.0,
            ));
            assert!(game.level_send_particles(level, &flame, None, at, [0.1; 3], 0.2, 2));
            assert!(game.level_send_particles_forced(level, &smoke, None, at, [0.1; 3], 0.2, 1));
            assert!(game.level_send_particles_at(level, &flame, None, &[at], [0.0; 3], 0.0, 1));
            assert!(game.level_level_event(level, 1500, [1, 64, 2], 0));
            assert!(game.level_global_level_event(level, 1023, [1, 64, 2], 0));
            assert!(game.entity_broadcast_event(cow, 3));
            assert!(game.player_play_sound(
                player,
                "minecraft:entity.player.burp",
                SoundSource::Players,
                1.0,
                1.0,
            ));
            assert!(game.player_stop_sound(
                player,
                Some("minecraft:entity.player.burp"),
                Some(SoundSource::Players),
            ));
            game.transaction_close(&abort_seal, false);

            assert!(game.creatures.lan_sounds.is_empty());
            assert!(game.creatures.lan_particles.is_empty());
            assert!(game.level_outbox.events.is_empty());
            assert!(game.hub_outbox.global_events.is_empty());
            assert!(game.level_outbox.entity_events.is_empty());
            assert!(packets(&rx).is_empty());
            // Aborted PlayerRef::play_sound must not have advanced world.random.
            let expected_seed = expected_rng.next_long();

            // Now commit a nested transaction with every effect kind and verify exact order.
            let outer = game.transaction_open();
            assert!(game.entity_play_sound(cow, "minecraft:entity.cow.ambient", 0.5, 1.5));
            assert!(game.level_send_particles_forced(
                level,
                &smoke,
                None,
                [0.0, 64.0, 0.0],
                [0.1; 3],
                0.2,
                1,
            ));
            assert!(game.level_level_event(level, 1500, [1, 64, 2], 0));
            assert!(game.level_global_level_event(level, 1023, [1, 64, 2], 0));

            let inner = game.transaction_open();
            assert!(game.entity_play_bound_sound(
                cow,
                "minecraft:entity.cow.hurt",
                SoundSource::Neutral,
                1.0,
                1.0,
            ));
            assert!(game.level_send_particles_at(
                level,
                &flame,
                None,
                &[[2.0, 64.0, 2.0], [3.0, 64.0, 3.0]],
                [0.0; 3],
                0.0,
                1,
            ));
            assert!(game.entity_broadcast_event(cow, 3));
            assert!(game.player_play_sound(
                player,
                "minecraft:entity.player.burp",
                SoundSource::Players,
                0.8,
                1.2,
            ));
            assert!(game.player_stop_sound(
                player,
                Some("minecraft:entity.player.burp"),
                Some(SoundSource::Players),
            ));
            game.transaction_close(&inner, true);

            // Nothing published before root commit.
            assert!(game.creatures.lan_sounds.is_empty());
            assert!(game.creatures.lan_particles.is_empty());
            assert!(game.level_outbox.events.is_empty());
            assert!(game.hub_outbox.global_events.is_empty());
            assert!(game.level_outbox.entity_events.is_empty());
            assert!(packets(&rx).is_empty());

            game.transaction_close(&outer, true);

            assert_eq!(game.creatures.lan_sounds.len(), 2);
            assert_eq!(
                game.creatures.lan_sounds[0].sound,
                "minecraft:entity.cow.ambient"
            );
            assert_eq!(game.creatures.lan_sounds[0].entity, None);
            assert_eq!(
                game.creatures.lan_sounds[1].sound,
                "minecraft:entity.cow.hurt"
            );
            assert_eq!(game.creatures.lan_sounds[1].entity, Some(10));

            assert_eq!(game.creatures.lan_particles.len(), 3);
            assert!(game.creatures.lan_particles[0].force);
            assert_eq!(game.creatures.lan_particles[0].at, [0.0, 64.0, 0.0]);
            assert!(!game.creatures.lan_particles[1].force);
            assert_eq!(game.creatures.lan_particles[1].at, [2.0, 64.0, 2.0]);
            assert_eq!(game.creatures.lan_particles[2].at, [3.0, 64.0, 3.0]);

            assert_eq!(game.level_outbox.events.len(), 1);
            assert_eq!(game.level_outbox.events[0].kind, 1500);
            assert_eq!(
                game.hub_outbox.global_events,
                [("minecraft:overworld", 1023, [1, 64, 2], 0)]
            );
            assert_eq!(game.queued_entity_packets(), [(10, 3)]);

            let sent = packets(&rx);
            assert_eq!(sent.len(), 2);
            let Clientbound::Sound(p) = &sent[0] else {
                panic!("expected player sound packet first");
            };
            assert_eq!(p.seed, expected_seed);
            assert!(matches!(sent[1], Clientbound::StopSound(_)));

            // Global level event with global_sound_events = false also defers and falls back
            // to a plain level event on commit.
            game.level_outbox.events.clear();
            game.hub_outbox.global_events.clear();
            assert!(
                game.ui
                    .rules
                    .set("global_sound_events", RuleValue::Bool(false))
            );
            let local_global = game.transaction_open();
            assert!(game.level_global_level_event(level, 1028, [4, 64, 5], 0));
            assert!(game.level_outbox.events.is_empty());
            assert!(game.hub_outbox.global_events.is_empty());
            game.transaction_close(&local_global, true);
            assert!(game.hub_outbox.global_events.is_empty());
            assert_eq!(game.level_outbox.events.len(), 1);
            assert_eq!(game.level_outbox.events[0].kind, 1028);
            assert_eq!(game.level_outbox.events[0].pos, [4, 64, 5]);
        });
    }

    /// `level_play_sound` passes the excluded player's connection, leaves no one out for a fake
    /// player, and refuses a stale player handle without queuing a sound.
    #[test]
    #[ignore = "daily"]
    fn level_play_sound_excludes_a_player() {
        use mod_api::{EntityRef, WorldEpoch};
        super::super::native_guest_turn_tests::with_guests(|game| {
            let level = game.level("minecraft:overworld").expect("a level");
            let at = [3.0, 64.0, 5.0];
            let guest = game.player(12).expect("guest 12");
            assert!(game.level_play_sound_except(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                1.0,
                None,
            ));
            assert_eq!(game.creatures.lan_sounds[0].except, None);

            assert!(game.level_play_sound_except(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                1.0,
                Some(guest),
            ));
            assert_eq!(game.creatures.lan_sounds[1].except, Some(12));

            let fake = game
                .fake_player(level, 1234, "machine")
                .expect("fake player");
            assert!(game.level_play_sound_except(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                1.0,
                Some(fake),
            ));
            assert_eq!(game.creatures.lan_sounds[2].except, None);

            let stale = mod_api::__private::game::player_ref(
                EntityRef::new(WorldEpoch::new(guest.entity().epoch().get() + 1), 12),
                12,
            );
            assert!(!game.level_play_sound_except(
                level,
                "minecraft:block.bell.use",
                at,
                SoundSource::Blocks,
                1.0,
                1.0,
                Some(stale),
            ));
            assert_eq!(game.creatures.lan_sounds.len(), 3);
        });
    }
}
