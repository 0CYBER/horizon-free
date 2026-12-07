//! `ArmorStand.handleEntityEvent` 32 on a client (#20907): a server's first
//! hit sends only the event, so the window's stand must wobble and play the hit
//! sound from it.
use super::*;
use crate::game::{
    Audio, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
};
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn entity_event_32_wobbles_the_windows_stand_and_plays_its_hit() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&ResourceSource::directory(root.clone())),
        None,
    )
    .unwrap();
    let (client, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(client, "StandHitTest").unwrap();
    // A stand as `AddEntity` gives it (`remote_objects`): never hit yet.
    game.armor_stands
        .push(ArmorStand::new(42, Vec3::new(2.0, 64.0, 3.0), 0.0));
    game.world.game_time = 100;
    game.audio.capture = Some(Vec::new());
    game.handle_packet(C::EntityEvent(play::EntityEvent { id: 42, event: 32 }))
        .unwrap();
    // `lastHit = level.getGameTime()`: the renderer wobbles for five ticks.
    assert_eq!(game.armor_stands[0].last_hit, 100);
    // `playLocalSound(x, y, z, ARMOR_STAND_HIT, getSoundSource() = NEUTRAL, 0.3, 1.0)`.
    let sounds: Vec<_> = game
        .audio
        .capture
        .take()
        .unwrap()
        .into_iter()
        .map(|s| (s.event, s.position, s.source, s.volume, s.pitch))
        .collect();
    assert_eq!(
        sounds,
        [(
            "minecraft:entity.armor_stand.hit".to_owned(),
            [2.0, 64.0, 3.0],
            horizon_client::sound_engine::NEUTRAL,
            0.3,
            1.0
        )]
    );
}
