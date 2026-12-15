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

    // An equine mount (camel/horse/llama) snaps every rider to its previous
    // head view `(yHeadRotO, xRotO)` on every passenger-list rebuild:
    // `AbstractHorse.addPassenger` calls `absSnapRotationTo` on each passenger
    // entity, armor stands included.
    use horizon_client::{entities::ArmorStand, mobs::Mob};
    let camel_type = game.res.mob_types().get("minecraft:camel").unwrap().clone();
    let zombie_type = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let mut camel = Mob::new(40, camel_type, Vec3::new(0.5, 64.0, 0.5), 10.0);
    camel.yaw = 10.0;
    camel.previous_yaw = 15.0;
    camel.head_yaw = 20.0;
    camel.previous_head_yaw = -170.5;
    camel.head_pitch = 5.0;
    camel.previous_head_pitch = 100.0;
    game.mobs.push(camel);

    let mut zombie = Mob::new(41, zombie_type, Vec3::new(0.5, 64.0, 0.5), 45.0);
    zombie.yaw = 45.0;
    zombie.previous_yaw = 40.0;
    zombie.head_yaw = 50.0;
    zombie.previous_head_yaw = 48.0;
    zombie.head_pitch = -15.0;
    zombie.previous_head_pitch = -12.0;
    game.mobs.push(zombie);

    let mut stand = ArmorStand::new(42, Vec3::new(0.5, 64.0, 0.5), 30.0);
    stand.pitch = 10.0;
    game.armor_stands.push(stand);

    game.yaw = 0.0;
    game.pitch = 25.0;
    game.rope_rot_old = (0.0, 25.0);

    game.remote_set_passengers(40, &[7, 41, 42]);
    assert_eq!(game.riding, Some(40));
    assert_eq!(game.yaw, -170.5);
    assert_eq!(game.rope_rot_old.0, -170.5);
    assert_eq!(game.pitch, 90.0);
    assert_eq!(game.rope_rot_old.1, 90.0);
    let z = game.mobs.iter().find(|m| m.id == 41).unwrap();
    assert_eq!(
        (z.yaw, z.previous_yaw, z.head_pitch, z.previous_head_pitch),
        (-170.5, -170.5, 90.0, 90.0)
    );
    let s = game.armor_stands.iter().find(|a| a.id == 42).unwrap();
    assert_eq!(s.vehicle, Some(40));
    assert_eq!((s.yaw, s.previous_yaw, s.pitch), (-170.5, -170.5, 90.0));

    // A subsequent rebuild still snaps every rider, and a non-finite mount
    // pitch leaves each rider's pitch untouched.
    game.yaw = 12.0;
    game.pitch = -5.0;
    let c = game.mobs.iter_mut().find(|m| m.id == 40).unwrap();
    c.previous_head_yaw = 42.0;
    c.previous_head_pitch = f32::NAN;
    game.remote_set_passengers(40, &[7, 41]);
    assert_eq!(game.yaw, 42.0);
    assert_eq!(game.rope_rot_old.0, 42.0);
    assert_eq!(game.pitch, -5.0, "non-finite mount pitch keeps rider pitch");
    assert_eq!(game.rope_rot_old.1, -5.0);
    let z = game.mobs.iter().find(|m| m.id == 41).unwrap();
    assert_eq!((z.yaw, z.previous_yaw), (42.0, 42.0));
    assert_eq!((z.head_pitch, z.previous_head_pitch), (90.0, 90.0));
}
