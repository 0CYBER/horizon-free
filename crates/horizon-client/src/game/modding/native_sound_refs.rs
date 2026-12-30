//! Sounds to one player and sounds that follow an entity, for server mods
//! through a `PlayerRef` and an `EntityRef` (docs/modding/src/how-to/native-mods.md):
//! `StopSoundCommand`'s packet, a `ClientboundSoundPacket` for one player
//! (`PlaySoundCommand`) and `Level.playSound(null, entity, ...)`, which
//! sends a `ClientboundSoundEntityPacket` to the players in range. Playback refuses
//! stale handles, unavailable listeners, unknown `minecraft:` events when the
//! server has a registry, and negative or non-finite volume and pitch.
use super::{
    Game,
    commands::Target,
    native_hooks::{mod_sound_ok, sound_id},
    native_level_effects::{PendingLevelEffect, SoundBinding},
};
use mod_api::{EntityRef, PlayerRef, PlayerSoundRefusal, SoundSource};

impl Game<'_> {
    /// Where `player` is reached now: the window's own player or a guest.
    pub(super) fn native_player_sound_target(&self, player: PlayerRef) -> Option<Target> {
        if self.player(player.uuid()) != Some(player) {
            return None;
        }
        match self.native_entity_target(player.entity())? {
            t @ (Target::Player | Target::Guest(_)) => Some(t),
            _ => None,
        }
    }
    /// Whether the server's registry has `sound`, when it is a vanilla
    /// event; a mod's goes by name.
    pub(super) fn native_sound_known(&self, sound: &str) -> bool {
        !sound.starts_with("minecraft:")
            || self.lan.as_ref().is_none_or(|host| {
                host.hub
                    .registry_id("minecraft:sound_event", sound)
                    .is_some()
            })
    }
    /// `StopSoundCommand` for one player: their client stops the playing
    /// sounds that match `sound` (an event id) and `source`; `None` matches
    /// any. True means sent.
    pub(super) fn player_stop_sound(
        &mut self,
        player: PlayerRef,
        sound: Option<&str>,
        source: Option<SoundSource>,
    ) -> bool {
        let Some(target) = self.native_player_sound_target(player) else {
            return false;
        };
        if sound.is_some_and(|s| !sound_id(s)) {
            return false;
        }
        self.emit_level_effect(PendingLevelEffect::PlayerStopSound {
            target,
            sound: sound.map(str::to_owned),
            source: source.map(SoundSource::index),
        });
        true
    }
    /// `PlaySoundCommand` for one player: plays sound event `sound` at the
    /// player, for them only, under `source`'s volume slider. The seed is the
    /// level random's `nextLong`, drawn once per call. True means sent, not
    /// heard.
    pub(super) fn player_play_sound(
        &mut self,
        player: PlayerRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        self.queue_player_sound(player, sound, source, None, volume, pitch)
            .is_ok()
    }
    pub(super) fn player_play_sound_at(
        &mut self,
        player: PlayerRef,
        sound: &str,
        source: SoundSource,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
    ) -> Result<(), PlayerSoundRefusal> {
        self.queue_player_sound(player, sound, source, Some(at), volume, pitch)
    }
    fn queue_player_sound(
        &mut self,
        player: PlayerRef,
        sound: &str,
        source: SoundSource,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
    ) -> Result<(), PlayerSoundRefusal> {
        let target = self
            .native_player_sound_target(player)
            .ok_or(PlayerSoundRefusal::Unavailable)?;
        let at = at
            .or_else(|| self.target_position(target))
            .ok_or(PlayerSoundRefusal::Unavailable)?;
        // SoundHolder reads inline names with a 32,767-character limit.
        // Valid sound identifiers are ASCII, so bytes and characters agree.
        if sound.len() > 32_767 || !mod_sound_ok(sound, at, source.index(), volume, pitch) {
            return Err(PlayerSoundRefusal::InvalidParameters);
        }
        if !self.native_sound_known(sound) {
            return Err(PlayerSoundRefusal::UnknownEvent);
        }
        self.emit_level_effect(PendingLevelEffect::PlayerSound {
            target: player,
            sound: sound.to_owned(),
            at,
            volume,
            pitch,
            source: source.index(),
        });
        Ok(())
    }
    /// Connection id of `except` to omit from a level sound
    /// (`Level.playSeededSound`). `Ok(None)` when `except` is `None` or refers
    /// to the integrated host player; `Ok(Some(conn))` for an online guest;
    /// `Err(())` for a stale or offline player handle.
    pub(super) fn native_sound_except(&self, except: Option<PlayerRef>) -> Result<Option<u32>, ()> {
        let Some(player) = except else {
            return Ok(None);
        };
        let target = self.native_player_sound_target(player).ok_or(())?;
        Ok(match target {
            Target::Player => self.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        })
    }
    /// Shared body for `entity_play_bound_sound` and
    /// `entity_play_seeded_bound_sound`.
    fn native_bound_sound(
        &mut self,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
        seed: Option<i64>,
    ) -> bool {
        let Ok(except) = self.native_sound_except(except) else {
            return false;
        };
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        let (Some(level), Some(at)) = (self.entity_level(entity), self.target_position(target))
        else {
            return false;
        };
        let id = super::entity_id_to_wire(entity.id());
        self.native_queue_sound(
            level,
            sound,
            at,
            source,
            volume,
            pitch,
            SoundBinding {
                except,
                entity: Some(id),
            },
            seed,
        )
    }
    /// `Level.playSound(null, entity, sound, source, volume, pitch)`: plays
    /// sound event `sound` bound to the entity, so that it follows it, for
    /// the players within range (16 blocks, times the volume above 1) of
    /// where it is now, the entity's own player too. True means queued, not
    /// heard; false for an entity outside the level in place.
    pub(super) fn entity_play_bound_sound(
        &mut self,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        self.native_bound_sound(entity, sound, source, volume, pitch, None, None)
    }
    /// `ServerLevel.playSeededSound(except, entity, sound, source, volume, pitch, seed)`:
    /// plays sound event `sound` bound to the entity with an explicit `seed`,
    /// leaving out `except` if given. Does not advance the sound-seed stream.
    pub(super) fn entity_play_seeded_bound_sound(
        &mut self,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
        seed: i64,
    ) -> bool {
        self.native_bound_sound(entity, sound, source, volume, pitch, except, Some(seed))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::lan::LanSettings;
    use super::super::native_entity_refs::tests::with_game;
    use horizon_client::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::packets::{configuration::ClientInformation, play::Clientbound};
    use mod_api::__private::game::*;
    use mod_api::{PlayerSoundRefusal, SoundSource, WorldEpoch};
    use std::sync::{
        Arc,
        atomic::{AtomicI32, AtomicUsize},
        mpsc::Receiver,
    };

    pub(in crate::game) fn guest(conn: u32, uuid: u128, at: [f64; 3]) -> (Guest, Receiver<Out>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut g = Guest::new(
            Joined {
                conn,
                uuid,
                name: format!("guest{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            at,
            10,
        );
        g.placed = true;
        (g, rx)
    }

    pub(in crate::game) fn packets(rx: &Receiver<Out>) -> Vec<Clientbound> {
        let mut out = Vec::new();
        while let Ok(Out::Packet(body)) = rx.try_recv() {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(p) = Clientbound::decode(id, reader.rest()) {
                out.push(p);
            }
        }
        out
    }

    #[test]
    #[ignore = "daily"]
    fn sounds_reach_the_right_connections() {
        with_game(|game| {
            let net = NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::lan(0, String::new(), 3)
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
                max_players: 3,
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
            let (a, rx_a) = guest(21, 21, [1.0, 64.0, 2.0]);
            let (b, rx_b) = guest(22, 22, [3.0, 64.0, 2.0]);
            let (far, rx_far) = guest(23, 23, [900.0, 64.0, 2.0]);
            game.lan.as_mut().unwrap().hub.guests.extend([a, b, far]);
            let pa = game.player(21).unwrap();
            let pb = game.player(22).unwrap();
            let sound = "minecraft:entity.player.burp";

            // stop_sound: only the named player's connection.
            assert!(game.player_stop_sound(pa, Some(sound), Some(SoundSource::Players)));
            assert!(game.player_stop_sound(pa, None, None));
            assert!(!game.player_stop_sound(pa, Some("bad id"), None));
            let got = packets(&rx_a);
            assert_eq!(got.len(), 2);
            let Clientbound::StopSound(first) = &got[0] else {
                panic!("expected stop sound")
            };
            assert_eq!(first.sound.as_deref(), Some(sound));
            assert_eq!(first.source, Some(SoundSource::Players.index() as i32));
            let Clientbound::StopSound(second) = &got[1] else {
                panic!("expected stop sound")
            };
            assert_eq!((second.sound.clone(), second.source), (None, None));
            assert!(packets(&rx_b).is_empty());

            // play_sound: one packet for one player, at their position.
            assert!(game.player_play_sound(pb, sound, SoundSource::Neutral, 0.5, 1.5));
            assert!(!game.player_play_sound(pb, sound, SoundSource::Neutral, 1.0, f32::NAN));
            assert!(!game.player_play_sound(
                pb,
                "minecraft:no.such.sound",
                SoundSource::Neutral,
                1.0,
                1.0
            ));
            assert!(packets(&rx_a).is_empty());
            let got = packets(&rx_b);
            assert_eq!(got.len(), 1);
            let Clientbound::Sound(p) = &got[0] else {
                panic!("expected sound")
            };
            assert_eq!((p.x, p.y, p.z), (24, 512, 16));
            assert_eq!((p.volume, p.pitch), (0.5, 1.5));
            assert_eq!(p.source, SoundSource::Neutral.index() as i32);

            // A stale handle and an offline player fail.
            let stale = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(
                    WorldEpoch::new(pa.entity().epoch().get() + 1),
                    pa.entity().id(),
                ),
                pa.fields().uuid,
            );
            assert!(!game.player_stop_sound(stale, None, None));
            assert!(!game.player_play_sound(stale, sound, SoundSource::Players, 1.0, 1.0));
            assert!(game.player(99).is_none());

            // A cue by the first two guests is for the distant third guest alone.
            // The enclosing transaction outlives that guest's turn.
            let listener = game.player(23).unwrap();
            let at = [1.625, 64.125, -2.25];
            let source = SoundSource::Blocks;
            assert_eq!(
                stale.play_sound_at(game, sound, source, at, 1.0, 1.0),
                Err(PlayerSoundRefusal::Unavailable)
            );
            assert_eq!(
                listener.play_sound_at(game, "minecraft:no.such.sound", source, at, 1.0, 1.0),
                Err(PlayerSoundRefusal::UnknownEvent)
            );
            for bad in [[f64::NAN, 0.0, 0.0], [0.0, 0.0, 268_435_456.0]] {
                assert_eq!(
                    listener.play_sound_at(game, sound, source, bad, 1.0, 1.0),
                    Err(PlayerSoundRefusal::InvalidParameters)
                );
            }
            // The largest inline event name must still decode at the listener.
            let cue = format!("test:{}", "a".repeat(32_762));
            assert_eq!(
                listener.play_sound_at(game, &format!("{cue}a"), source, at, 1.0, 1.0),
                Err(PlayerSoundRefusal::InvalidParameters)
            );
            let seal = game.transaction_open();
            game.as_guest(23, |g| {
                listener
                    .play_sound_at(g, &cue, source, at, 0.75, 1.25)
                    .unwrap();
            })
            .unwrap();
            assert!(packets(&rx_far).is_empty());
            game.transaction_close(&seal, true);
            assert!(packets(&rx_a).is_empty());
            assert!(packets(&rx_b).is_empty());
            let got = packets(&rx_far);
            let [Clientbound::Sound(p)] = got.as_slice() else {
                panic!("expected one private sound")
            };
            assert_eq!(p.sound, (-1, Some((cue, None))));
            assert_eq!((p.x, p.y, p.z), (13, 513, -18));
            assert_eq!((p.volume, p.pitch), (0.75, 1.25));
            assert_eq!(p.source, SoundSource::Blocks.index() as i32);

            // play_bound_sound: players in range get a SoundEntity packet.
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs
                .push(Mob::new(40, kind, Vec3::new(2.0, 64.0, 2.0), 0.0));
            let cow = game.entity(40).unwrap();
            assert!(game.entity_play_bound_sound(cow, sound, SoundSource::Neutral, 1.0, 1.0));
            assert!(!game.entity_play_bound_sound(cow, sound, SoundSource::Neutral, -1.0, 1.0));
            game.flush_native_sounds();
            for rx in [&rx_a, &rx_b] {
                let got = packets(rx);
                assert_eq!(got.len(), 1);
                let Clientbound::SoundEntity(p) = &got[0] else {
                    panic!("expected sound entity")
                };
                assert_eq!(p.id, 40);
                assert_eq!(p.source, SoundSource::Neutral.index() as i32);
            }
            assert!(packets(&rx_far).is_empty());
        });
    }

    /// `Level.playSound` draws its seed at the call, from the level's own
    /// sound-seed generator (`Level.soundSeedGenerator`), not the gameplay
    /// random; and a player exactly at the range edge is outside
    /// `PlayerList.broadcast`.
    #[test]
    #[ignore = "daily"]
    fn queued_sounds_draw_sound_seeds_at_play_and_cut_at_the_range_edge() {
        use horizon_core::random::RandomSource;

        with_game(|game| {
            let net = NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::lan(0, String::new(), 3)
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
                max_players: 3,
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
            let (near, rx_near) = guest(31, 31, [0.5, 64.0, 1.0]);
            let (edge, rx_edge) = guest(32, 32, [0.5, 64.0, 16.0]);
            game.lan.as_mut().unwrap().hub.guests.extend([near, edge]);

            let level = game.level("minecraft:overworld").unwrap();
            let sound = "minecraft:entity.player.burp";
            // The sound source's draws bookend the queue's: each queued sound
            // takes one of its own, distinct from every neighbour's.
            let before = game.lan.as_ref().unwrap().hub.next_sound_seed();
            let mut level_random = game.world.random.clone();
            for _ in 0..2 {
                assert!(game.native_queue_sound(
                    level,
                    sound,
                    [0.5, 64.0, 0.0],
                    SoundSource::Neutral,
                    1.0,
                    1.0,
                    super::SoundBinding::default(),
                    None,
                ));
            }
            // The gameplay random is exactly where it was: a mod's sound
            // moves no level draw.
            assert_eq!(
                game.world.random.next_long(),
                level_random.next_long(),
                "a queued sound draws no level-random long"
            );
            game.flush_native_sounds();

            let got = packets(&rx_near);
            assert_eq!(got.len(), 2, "both queued sounds reach the near player");
            let seeds: Vec<i64> = got
                .iter()
                .map(|packet| {
                    let Clientbound::Sound(p) = packet else {
                        panic!("expected sound")
                    };
                    p.seed
                })
                .collect();
            let after = game.lan.as_ref().unwrap().hub.next_sound_seed();
            assert_ne!(seeds[0], seeds[1], "each play draws its own seed");
            assert!(
                seeds.iter().all(|seed| *seed != before && *seed != after),
                "the queued sounds take the sound source's next draws"
            );
            assert!(
                packets(&rx_edge).is_empty(),
                "a player exactly at the range edge hears nothing"
            );
        });
    }

    fn recover_sound_stream(draw: i64) -> horizon_core::random::LegacyRandom {
        const MUL: u64 = 0x0005_DEEC_E66D;
        const MASK: u64 = (1u64 << 48) - 1;
        let lo = draw as i32;
        let hi = (draw.wrapping_sub(i64::from(lo)) >> 32) as i32;
        let hi_bits = (hi as u32 as u64) << 16;
        for low in 0u64..(1 << 16) {
            let s1 = hi_bits | low;
            let s2 = s1.wrapping_mul(MUL).wrapping_add(11) & MASK;
            if (s2 >> 16) as i32 == lo {
                return horizon_core::random::LegacyRandom::new((s2 ^ MUL) as i64);
            }
        }
        unreachable!("every LegacyRandom::next_long output has a 48-bit state");
    }

    /// Seeded positional and entity-bound sound playback leaves the hub's
    /// sound-seed stream untouched and respects `except`, while
    /// `next_sound_seed` and unseeded playback each advance it by one draw.
    #[test]
    #[ignore = "daily"]
    fn seeded_play_preserves_sound_seed_stream_while_unseeded_and_next_advance_by_one() {
        use horizon_core::random::RandomSource;

        with_game(|game| {
            let net = NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::lan(0, String::new(), 3)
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
                max_players: 3,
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
            let (a, rx_a) = guest(41, 41, [1.0, 64.0, 2.0]);
            let (b, rx_b) = guest(42, 42, [3.0, 64.0, 2.0]);
            let (far, rx_far) = guest(43, 43, [900.0, 64.0, 2.0]);
            game.lan.as_mut().unwrap().hub.guests.extend([a, b, far]);

            let level = game.level("minecraft:overworld").unwrap();
            let pa = game.player(41).unwrap();
            let pb = game.player(42).unwrap();
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs
                .push(Mob::new(50, kind, Vec3::new(2.0, 64.0, 2.0), 0.0));
            let cow = game.entity(50).unwrap();
            let sound = "minecraft:entity.player.burp";

            // Draw once and lock onto the hub's sound-seed stream.
            let first = game.level_next_sound_seed(level).expect("a sound seed");
            let mut expected = recover_sound_stream(first);

            // Seeded positional and entity-bound plays do not advance the stream.
            assert!(game.level_play_seeded_sound(
                level,
                sound,
                [2.0, 64.0, 2.0],
                SoundSource::Neutral,
                1.0,
                1.0,
                Some(pa),
                42,
            ));
            assert!(game.entity_play_seeded_bound_sound(
                cow,
                sound,
                SoundSource::Neutral,
                1.0,
                1.0,
                Some(pb),
                -99,
            ));
            let after_seeded = game.level_next_sound_seed(level).expect("a sound seed");
            assert_eq!(
                after_seeded,
                expected.next_long(),
                "seeded plays must leave the sound-seed stream untouched"
            );

            // Each unseeded play advances the stream by exactly one draw.
            assert!(game.level_play_sound(
                level,
                sound,
                [2.0, 64.0, 2.0],
                SoundSource::Neutral,
                1.0,
                1.0,
            ));
            let unseeded_level_seed = expected.next_long();
            assert!(game.entity_play_bound_sound(cow, sound, SoundSource::Neutral, 1.0, 1.0));
            let unseeded_bound_seed = expected.next_long();
            let after_unseeded = game.level_next_sound_seed(level).expect("a sound seed");
            assert_eq!(
                after_unseeded,
                expected.next_long(),
                "each unseeded play must advance the sound-seed stream by one"
            );

            // Refusals (stale level, stale except, bad pitch, unknown vanilla
            // event) queue nothing and leave the stream untouched.
            let stale_level =
                mod_api::LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            let stale_player = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(
                    WorldEpoch::new(pa.entity().epoch().get() + 1),
                    pa.entity().id(),
                ),
                pa.fields().uuid,
            );
            assert_eq!(game.level_next_sound_seed(stale_level), None);
            assert!(!game.level_play_seeded_sound(
                stale_level,
                sound,
                [2.0, 64.0, 2.0],
                SoundSource::Neutral,
                1.0,
                1.0,
                None,
                7,
            ));
            assert!(!game.level_play_seeded_sound(
                level,
                sound,
                [2.0, 64.0, 2.0],
                SoundSource::Neutral,
                1.0,
                1.0,
                Some(stale_player),
                7,
            ));
            assert!(!game.entity_play_seeded_bound_sound(
                cow,
                sound,
                SoundSource::Neutral,
                1.0,
                f32::NAN,
                None,
                7,
            ));
            assert!(!game.entity_play_seeded_bound_sound(
                cow,
                sound,
                SoundSource::Neutral,
                1.0,
                1.0,
                Some(stale_player),
                7,
            ));
            // An unknown `minecraft:` event is refused up front, seeded or
            // not, rather than queued and dropped at the flush.
            assert!(!game.level_play_seeded_sound(
                level,
                "minecraft:no.such.sound",
                [2.0, 64.0, 2.0],
                SoundSource::Neutral,
                1.0,
                1.0,
                None,
                7,
            ));
            assert!(!game.entity_play_seeded_bound_sound(
                cow,
                "minecraft:no.such.sound",
                SoundSource::Neutral,
                1.0,
                1.0,
                None,
                7,
            ));
            assert!(!game.level_play_sound(
                level,
                "minecraft:no.such.sound",
                [2.0, 64.0, 2.0],
                SoundSource::Neutral,
                1.0,
                1.0,
            ));
            assert_eq!(
                game.level_next_sound_seed(level),
                Some(expected.next_long()),
                "refusals must not advance the sound-seed stream"
            );

            game.flush_native_sounds();

            // Guest A was excluded from the seeded positional sound (42).
            let got_a = packets(&rx_a);
            assert_eq!(got_a.len(), 3);
            let Clientbound::SoundEntity(p) = &got_a[0] else {
                panic!("expected seeded sound entity for guest A");
            };
            assert_eq!((p.id, p.seed), (50, -99));
            let Clientbound::Sound(p) = &got_a[1] else {
                panic!("expected unseeded positional sound for guest A");
            };
            assert_eq!(p.seed, unseeded_level_seed);
            let Clientbound::SoundEntity(p) = &got_a[2] else {
                panic!("expected unseeded sound entity for guest A");
            };
            assert_eq!((p.id, p.seed), (50, unseeded_bound_seed));

            // Guest B was excluded from the seeded bound sound (-99).
            let got_b = packets(&rx_b);
            assert_eq!(got_b.len(), 3);
            let Clientbound::Sound(p) = &got_b[0] else {
                panic!("expected seeded positional sound for guest B");
            };
            assert_eq!(p.seed, 42);
            let Clientbound::Sound(p) = &got_b[1] else {
                panic!("expected unseeded positional sound for guest B");
            };
            assert_eq!(p.seed, unseeded_level_seed);
            let Clientbound::SoundEntity(p) = &got_b[2] else {
                panic!("expected unseeded sound entity for guest B");
            };
            assert_eq!((p.id, p.seed), (50, unseeded_bound_seed));

            assert!(packets(&rx_far).is_empty());
        });
    }
}
