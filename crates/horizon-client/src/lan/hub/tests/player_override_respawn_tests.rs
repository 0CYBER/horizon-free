//! A mod's weather and time for one player (`Guest::weather_override`, `time_override`) across a
//! respawn: kept, and sent, in the same level; dropped in another.
use super::*;

/// The weather game events and the clocks a guest was sent.
fn sent(
    rx: &std::sync::mpsc::Receiver<crate::lan::Out>,
) -> (Vec<(u8, f32)>, Vec<play::ClockState>) {
    let (mut weather, mut clocks) = (Vec::new(), Vec::new());
    while let Ok(out) = rx.try_recv() {
        let crate::lan::Out::Packet(body) = out else {
            continue;
        };
        let mut r = horizon_protocol::buf::Reader::new(&body);
        let id = r.varint().unwrap();
        match C::decode(id, r.rest()).unwrap() {
            C::GameEvent(p)
                if [
                    game_event::START_RAINING,
                    game_event::STOP_RAINING,
                    game_event::RAIN_LEVEL,
                    game_event::THUNDER_LEVEL,
                ]
                .contains(&p.event) =>
            {
                weather.push((p.event, p.param));
            }
            C::SetTime(p) => clocks.extend(p.clocks),
            _ => {}
        }
    }
    (weather, clocks)
}

/// A player given clear weather and a stopped midday clock in a rainy level keeps both when they
/// respawn there: the respawn's level info is theirs, not the level's. Respawning in another
/// level drops both, and the level's own are sent.
#[test]
fn a_respawn_keeps_a_players_own_weather_and_time_only_in_the_same_level() {
    let (mut hub, rx) = hub_with_a_guest();
    hub.clock_ids = vec![0];
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    world.weather.raining = true;
    world.weather.rain_level.1 = 1.0;
    world.weather.thunder_level.1 = 0.5;
    world.day_time = 18_000;
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
    };
    let own = |hub: &mut Hub| {
        hub.guests.update(0, |g| {
            g.weather_override = Some((0.0, 0.0));
            g.time_override = Some((6000, false));
        });
    };
    own(&mut hub);
    let here = hub.guests[0].dimension.clone();
    sent(&rx);
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, clocks) = sent(&rx);
    assert_eq!(hub.guests[0].weather_override, Some((0.0, 0.0)));
    assert_eq!(hub.guests[0].time_override, Some((6000, false)));
    assert!(
        weather
            .iter()
            .all(|&(event, param)| event != game_event::START_RAINING
                && (event == game_event::STOP_RAINING || param == 0.0)),
        "the player's clear weather, not the level's rain: {weather:?}"
    );
    assert!(weather.contains(&(game_event::STOP_RAINING, 0.0)));
    assert!(
        clocks
            .iter()
            .all(|c| c.clock != 0 || (c.total_ticks == 6000 && c.rate == 0.0)),
        "the player's stopped clock: {clocks:?}"
    );
    // A respawn into another level than the one the player was in.
    own(&mut hub);
    hub.guests
        .update(0, |g| g.dimension = "minecraft:the_nether".to_owned());
    assert_ne!(here, "minecraft:the_nether");
    sent(&rx);
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    assert_eq!(hub.guests[0].weather_override, None);
    assert_eq!(hub.guests[0].time_override, None);
    let (weather, clocks) = sent(&rx);
    assert!(weather.contains(&(game_event::START_RAINING, 0.0)));
    assert!(
        clocks
            .iter()
            .any(|c| c.clock == 0 && c.total_ticks == 18_000)
    );
}
