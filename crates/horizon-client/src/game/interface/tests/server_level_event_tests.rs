//! `LevelEventHandler.levelEvent` arms a vanilla server reaches only through
//! `ClientboundLevelEventPacket`: dispensers, droppers and crafters, the ghast,
//! blaze, wither, bat and dragon, a brewing stand and mob conversions (#20892).
use crate::game::*;
use horizon_client::particles::ParticleType;
use horizon_core::random::{LegacyRandom, RandomSource};

/// A level event sound's pitch in `LevelEventHandler.levelEvent`: a constant,
/// or drawn from the client level's random `r`.
#[derive(Clone, Copy)]
enum Pitch {
    Fixed(f32),
    /// `(r.nextFloat() - r.nextFloat()) * 0.2F + 1.0F`.
    Voice,
    /// `r.nextFloat() * 0.1F + 0.9F`.
    Slight,
    /// `0.8F + r.nextFloat() * 0.3F`.
    Growl,
    /// `0.4F / (r.nextFloat() * 0.4F + 0.8F)`.
    Wind,
}

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let mut resources = None;
    let mut g = crate::game::game_tests::tests::server_game(&mut resources);
    g.options.dedicated = Some(Vec::new());
    g.world = World::new(g.res.facts().air, 1);
    // A hosting `Game` captures what it plays for its guests.
    g.audio.capture = Some(Vec::new());
    g.particles.requested = Some(Vec::new());
    test(&mut g);
}

/// Each id plays its `playLocalSound`, the smoke events shoot ten particles
/// out of the front and 2008 draws one explosion. A host keeps these sounds out of its capture:
/// its guests get the level event and play it themselves.
#[test]
#[ignore = "daily"]
fn level_events_from_a_server_play_their_sounds_and_particles() {
    with_game(|g| {
        // `playLocalSound(pos, sound, source, volume, pitch, false)` in
        // `LevelEventHandler.levelEvent`, one per id (read from the 26.3 and 26.4.1 jars).
        use Pitch::{Fixed, Growl, Slight, Voice, Wind};
        let sounds: &[(i32, &str, &str, f32, Pitch)] = &[
            (1000, "block.dispenser.dispense", "block", 1.0, Fixed(1.0)),
            (1001, "block.dispenser.fail", "block", 1.0, Fixed(1.2)),
            (1002, "block.dispenser.launch", "block", 1.0, Fixed(1.2)),
            (
                1004,
                "entity.firework_rocket.shoot",
                "neutral",
                1.0,
                Fixed(1.2),
            ),
            (1015, "entity.ghast.warn", "hostile", 10.0, Voice),
            (1016, "entity.ghast.shoot", "hostile", 10.0, Voice),
            (1017, "entity.ender_dragon.shoot", "hostile", 10.0, Voice),
            (1018, "entity.blaze.shoot", "hostile", 2.0, Voice),
            (
                1020,
                "entity.zombie.attack_iron_door",
                "hostile",
                2.0,
                Voice,
            ),
            (1022, "entity.wither.break_block", "hostile", 2.0, Voice),
            (1024, "entity.wither.shoot", "hostile", 2.0, Voice),
            (1025, "entity.bat.takeoff", "neutral", 0.05, Voice),
            (1035, "block.brewing_stand.brew", "block", 1.0, Fixed(1.0)),
            (
                1040,
                "entity.zombie.converted_to_drowned",
                "hostile",
                2.0,
                Voice,
            ),
            (
                1041,
                "entity.husk.converted_to_zombie",
                "hostile",
                2.0,
                Voice,
            ),
            (
                1048,
                "entity.skeleton.converted_to_stray",
                "hostile",
                2.0,
                Voice,
            ),
            (1049, "block.crafter.craft", "block", 1.0, Fixed(1.0)),
            (1050, "block.crafter.fail", "block", 1.0, Fixed(1.0)),
            // SoundSource.BLOCKS, not the wind charge's own NEUTRAL.
            (1051, "entity.wind_charge.throw", "block", 0.5, Wind),
            (1055, "block.icicle.land", "block", 2.0, Slight),
            (
                1056,
                "entity.zombie.converted_to_frostbite",
                "hostile",
                2.0,
                Slight,
            ),
            (
                1057,
                "entity.frostbite.converted_to_zombie",
                "hostile",
                2.0,
                Slight,
            ),
            (
                1058,
                "entity.drowned.converted_to_zombie",
                "hostile",
                2.0,
                Voice,
            ),
            (3001, "entity.ender_dragon.growl", "hostile", 64.0, Growl),
        ];
        // The engine knows every one of them (the prepared resources may carry
        // no `sounds.json`), so each play leaves an instance to read.
        let events: Vec<String> = sounds
            .iter()
            .map(|(_, name, ..)| format!("\"{name}\": {{\"sounds\": [\"s\"]}}"))
            .collect();
        g.audio.engine.loaded = true;
        g.audio.engine.registry.add_file(
            "minecraft",
            format!("{{{}}}", events.join(",")).as_bytes(),
            &|_, _| true,
        );
        for (id, name, source, volume, pitch) in sounds {
            let sound = format!("minecraft:{name}");
            // The client level's random, seeded so a drawn pitch has an expected value.
            *g.particles.level_random() = LegacyRandom::new(7);
            let r = &mut LegacyRandom::new(7);
            let pitch = match pitch {
                Fixed(pitch) => *pitch,
                Voice => (r.next_float() - r.next_float()) * 0.2 + 1.0,
                Slight => r.next_float() * 0.1 + 0.9,
                Growl => 0.8 + r.next_float() * 0.3,
                Wind => 0.4 / (r.next_float() * 0.4 + 0.8),
            };
            let before = (0..=1000u64)
                .rev()
                .find(|i| g.audio.engine.instance(*i).is_some())
                .unwrap_or(0);
            g.level_event_at(*id, [3, 64, -2], 0);
            assert_eq!(
                g.audio.heard.get(&sound),
                Some(&1),
                "level event {id} plays {sound} once: {:?}",
                g.audio.heard
            );
            let played = (before + 1..=1000u64)
                .rev()
                .filter_map(|i| g.audio.engine.instance(i))
                .find(|i| i.identifier == sound)
                .unwrap_or_else(|| panic!("level event {id} starts {sound}"));
            assert_eq!(
                (
                    horizon_client::settings::SOUND_SOURCES[played.source],
                    played.volume,
                    played.pitch,
                    played.position,
                ),
                (*source, *volume, pitch, [3.5, 64.5, -1.5]),
                "level event {id}'s source, volume, pitch and position"
            );
        }
        let shared: Vec<_> = g
            .audio
            .capture
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| &s.event)
            .collect();
        assert!(
            shared.is_empty(),
            "the guests hear these from the level event, not a sound packet: {shared:?}"
        );
        assert_eq!(
            g.level_outbox.events.len(),
            sounds.len(),
            "each one reaches the guests as its level event"
        );
        // Facing up (data 1): ten smoke particles, then ten white smoke.
        g.level_event_at(2000, [3, 64, -2], 1);
        g.level_event_at(2010, [3, 64, -2], 1);
        g.level_event_at(2008, [3, 64, -2], 0);
        let drawn: Vec<_> = g
            .particles
            .requested
            .take()
            .unwrap()
            .into_iter()
            .map(|(options, at, _)| (options.ty, at))
            .collect();
        assert_eq!(drawn.len(), 21, "{drawn:?}");
        assert!(drawn[..10].iter().all(|(ty, _)| *ty == ParticleType::Smoke));
        assert!(
            drawn[10..20]
                .iter()
                .all(|(ty, _)| *ty == ParticleType::WhiteSmoke)
        );
        // Shot out of the top face: 0.61 above the centre.
        assert!(
            drawn[..20]
                .iter()
                .all(|(_, at)| (at[1] - 65.11).abs() < 0.26),
            "{drawn:?}"
        );
        assert_eq!(drawn[20], (ParticleType::Explosion, [3.5, 64.5, -1.5]));
    });
}
