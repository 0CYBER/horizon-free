//! `VaultBlockEntity.Client.emitConnectionParticlesForNearbyPlayers` on a
//! client (#20700): each connected player is looked up with
//! `ClientLevel.getPlayerByUUID`, which finds another player's entity the
//! client tracks as well as its own player, so the keyhole streams towards
//! every connected player within range. Prepared resources only.
use crate::game::{
    Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
};
use horizon_client::{
    containers::BlockEntity, mobs::Mob, motion::PlayerMotion, particles::ParticleType,
};
use horizon_core::geometry::Vec3;

const ME: [i32; 4] = [1, 2, 3, 4];
const NEAR: [i32; 4] = [5, 6, 7, 8];
const FAR: [i32; 4] = [9, 10, 11, 12];

#[test]
#[ignore = "daily"]
fn an_activated_vault_streams_towards_every_tracked_connected_player_in_range() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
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
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let (client, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(client, "VaultConnectionTest").unwrap();
    game.level.player_uuid = Some(ME);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    // Two other players' entities: one three blocks east, one twelve, past
    // the vault's 4.5-block particle range.
    let kind = crate::game::perspective::player_type(&root).unwrap();
    let remote = game.remote.as_mut().unwrap();
    for (id, uuid, x) in [(66, NEAR, 3.5), (67, FAR, 12.5)] {
        remote
            .level_players
            .insert(id, horizon_client::lan::playerdata::ints_uuid(uuid));
        game.mobs.push(Mob::new(
            id as u32,
            kind.clone(),
            Vec3::new(x, 64.0, 0.5),
            0.0,
        ));
    }
    let mut vault = BlockEntity::Vault(Box::default());
    if let BlockEntity::Vault(v) = &mut vault {
        v.connected_players = vec![ME, NEAR, FAR];
    }
    game.world.block_entities.insert((0, 64, 0), vault);
    game.particles.requested = Some(Vec::new());

    // LevelEvent 3015: emitActivationParticles, which streams first.
    game.trial_level_event(3015, [0, 64, 0], 0);

    // emitConnectionParticlesForPlayer aims from the keyhole (north face:
    // 0.5, 65.75, 0.0) at the player's middle, each speed offset by at most
    // half a block: the local stream's x speed is under 0.5, the near
    // player's 2.5 to 3.5, and the far one's would be over 11.5.
    let streams: Vec<_> = game
        .particles
        .requested
        .take()
        .unwrap()
        .into_iter()
        .filter(|(o, ..)| o.ty == ParticleType::VaultConnection)
        .map(|(_, _, v)| v[0])
        .collect();
    let local = streams.iter().filter(|x| x.abs() < 0.5).count();
    let near = streams.iter().filter(|x| (2.5..3.5).contains(*x)).count();
    assert!((2..=5).contains(&local), "{streams:?}");
    assert!((2..=5).contains(&near), "{streams:?}");
    assert_eq!(local + near, streams.len(), "{streams:?}");
}
