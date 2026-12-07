//! `ClientPacketListener.handleSetEntityPassengersPacket`: the window's player
//! getting into a boat faces the boat's heading (#20857).
use crate::game::{
    Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
};
use horizon_core::geometry::Vec3;

#[test]
#[ignore = "daily"]
fn boarding_a_boat_turns_the_view_to_its_heading() {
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
        ExecutionRole::Client,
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
    game.connect_local(client, "BoatTest").unwrap();
    game.remote.as_mut().unwrap().entity_id = 7;
    game.boats.push(crate::game::boats::Boat::new(
        30,
        "oak".into(),
        Vec3::new(0.5, 64.0, 3.5),
        90.0,
    ));
    game.carts.push(crate::game::minecarts::Minecart::new(
        31,
        crate::game::minecarts::CartKind::Rideable,
        Vec3::new(4.5, 64.0, 0.5),
    ));

    // Facing north, the player gets into a boat heading west.
    game.yaw = 180.0;
    game.rope_rot_old.0 = 180.0;
    game.remote_set_passengers(30, &[7]);
    assert_eq!(game.riding, Some(30));
    assert_eq!(game.yaw, 90.0, "yRot takes the boat's yaw");
    assert_eq!(game.rope_rot_old.0, 90.0, "so does yRotO");

    // Another passenger joining (`wasPlayerMounted`) leaves the view alone.
    game.yaw = 120.0;
    game.remote_set_passengers(30, &[7, 8]);
    assert_eq!(game.yaw, 120.0);

    // A minecart is no boat: its rider keeps looking where it looked.
    game.remote_set_passengers(30, &[]);
    game.yaw = 180.0;
    game.remote_set_passengers(31, &[7]);
    assert_eq!(game.riding, Some(31));
    assert_eq!(game.yaw, 180.0);
}
