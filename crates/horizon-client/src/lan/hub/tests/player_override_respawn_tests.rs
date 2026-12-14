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
    let here = hub.guests[0].dimension;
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
        .update(0, |g| g.dimension = "minecraft:the_nether".into());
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

/// `PlayerList.sendLevelInfo` tells a joiner the rain by `Level.isRaining`
/// (can have weather and rain level above 0.2), not by the raining flag:
/// a flag already set with the level still fading in (0.1), and a
/// weatherless level (no sky light) at full level, both send no rain
/// events, while the same flag at full level in the overworld sends them,
/// as does the fade-out direction (flag off, level still above 0.2).
/// Vanilla compares `(double) getRainLevel(1.0) > 0.2`, and `(double) 0.2f`
/// is above the double `0.2`, so exactly `0.2f` already sends rain while
/// `0.19f` sends none.
#[test]
fn a_joiner_is_told_the_rain_by_the_level_not_the_flag() {
    let (mut hub, rx) = hub_with_a_guest();
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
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
    let no_rain_events = |weather: &[(u8, f32)]| {
        weather
            .iter()
            .all(|&(event, _)| event != game_event::START_RAINING)
            && !weather
                .iter()
                .any(|&(event, _)| event == game_event::RAIN_LEVEL)
            && !weather
                .iter()
                .any(|&(event, _)| event == game_event::THUNDER_LEVEL)
    };
    // Mid-transition: the flag is set, the level is only 0.1 up.
    ctx.world.weather.raining = true;
    ctx.world.weather.rain_level = (0.09, 0.1);
    ctx.world.weather.thunder_level = (0.0, 0.0);
    sent(&rx);
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, _) = sent(&rx);
    assert!(no_rain_events(&weather), "transition: {weather:?}");
    assert!(
        !weather
            .iter()
            .any(|&(event, _)| event == game_event::STOP_RAINING)
    );
    // A weatherless level at a full rain level.
    ctx.world.weather.rain_level = (1.0, 1.0);
    ctx.world.weather.thunder_level = (1.0, 1.0);
    ctx.world.shape = crate::chunk::LevelShape::NETHER;
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, _) = sent(&rx);
    assert!(no_rain_events(&weather), "weatherless: {weather:?}");
    // The same flag and level where the level can have weather.
    ctx.world.shape = crate::chunk::LevelShape::OVERWORLD;
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, _) = sent(&rx);
    assert!(
        weather.contains(&(game_event::START_RAINING, 0.0)),
        "overworld rain: {weather:?}"
    );
    assert!(weather.contains(&(game_event::RAIN_LEVEL, 1.0)));
    assert!(weather.contains(&(game_event::THUNDER_LEVEL, 1.0)));
    // The other fade direction: the flag is already off, the level is
    // still above 0.2 on its way down, so the joiner is still told rain.
    ctx.world.weather.raining = false;
    ctx.world.weather.rain_level = (0.51, 0.5);
    ctx.world.weather.thunder_level = (0.0, 0.0);
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, _) = sent(&rx);
    assert!(
        weather.contains(&(game_event::START_RAINING, 0.0)),
        "fading out: {weather:?}"
    );
    assert!(weather.contains(&(game_event::RAIN_LEVEL, 0.5)));
    // Just below the threshold nothing is sent; at exactly 0.2f vanilla's
    // `(double) > 0.2` comparison already rains (0.2f widened is above 0.2d).
    ctx.world.weather.rain_level = (0.2, 0.19);
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, _) = sent(&rx);
    assert!(no_rain_events(&weather), "below threshold: {weather:?}");
    ctx.world.weather.rain_level = (0.21, 0.2);
    hub.respawn(0, [0.5, 64.0, 0.5], None, &ctx);
    let (weather, _) = sent(&rx);
    assert!(
        weather.contains(&(game_event::START_RAINING, 0.0)),
        "at threshold: {weather:?}"
    );
    assert!(weather.contains(&(game_event::RAIN_LEVEL, 0.2)));
}
