//! `ClientboundSetCameraPacket` (`ClientPacketListener.handleSetCamera`) and
//! `Camera.alignWithEntity`: a server's camera follows any entity the level
//! holds, not only mobs and armor stands.
use crate::game::boats::Boat;
use crate::game::remote_camera::{CameraEntities, dragon_camera_entity, mob_camera_entity};
use crate::game::tnt::PrimedTnt;
use horizon_client::entities::{ItemEntity, ItemFrame, Painting};
use horizon_client::items::ItemStack;
use horizon_client::mobs::Species;
use horizon_core::geometry::Vec3;
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;

fn boat(id: u32) -> Boat {
    Boat::new(id, "oak".into(), Vec3::new(10.5, 64.0, -3.5), 90.0)
}

fn frame(id: u32, pos: [i32; 3], facing: u8) -> ItemFrame {
    ItemFrame {
        id,
        pos,
        facing,
        glow: false,
        item: None,
        rotation: 0,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        check_interval: 0,
        attachment_lifetime: Default::default(),
        join: Default::default(),
        custom_name: None,
        random: horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        size_answer: None,
    }
}

fn tnt(id: u32) -> PrimedTnt {
    let at = Vec3::new(4.5, 64.0, 7.5);
    PrimedTnt {
        ticks: 0,
        rotation: [135.0, 0.0],
        join: Default::default(),
        attachment_lifetime: Default::default(),
        id,
        used_portal: false,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        fuse: 80,
        on_ground: false,
        support: Default::default(),
        fall_distance: 0.0,
        stuck: Vec3::ZERO,
        in_water: false,
        owner: None,
        guest: None,
        no_gravity: false,
        power: 4.0,
        block_state: None,
        size_answer: None,
    }
}

/// `ClientboundSetCameraPacket.getEntity` (`Level.getEntity`): the level holds
/// the id whatever kind of entity it names, and `Camera.alignWithEntity` reads
/// that entity — a boat's interpolated position, view rotation and
/// `EntityType.BOAT`'s eyes at 0.5625, with no living entity's scale; a
/// frame's position and zero eyes; primed TNT's 0.15.
#[test]
fn a_server_camera_takes_any_entity_the_level_holds() {
    let mut boat = boat(9);
    boat.previous = Vec3::new(10.0, 64.0, -3.5);
    boat.previous_yaw = 45.0;
    let frame = frame(11, [2, 64, -5], 3);
    let tnt = tnt(13);
    let entities = CameraEntities {
        mobs: &[],
        stands: &[],
        boats: std::slice::from_ref(&boat),
        frames: std::slice::from_ref(&frame),
        tnts: std::slice::from_ref(&tnt),
        displays: &Default::default(),
        dropped: &[],
        orbs: &[],
        falling: &[],
        paintings: &[],
        cushions: &[],
        others: &[],
        carts: &[],
        bolts: &[],
        crystals: &[],
        breaths: &[],
        interactions: &Default::default(),
        remote_knots: &Default::default(),
        knots: &[],
        hook: None,
        remote_hooks: &[],
        tridents: &[],
        rockets: &[],
        ominous: &[],
        fangs: &[],
        projectiles: &[],
        thrown_potions: &[],
        clouds: &[],
        general: &[],
        dragons: &Default::default(),
    };

    let view = entities.view(9).expect("a boat is a camera");
    assert_eq!(view.position, [10.5, 64.0, -3.5]);
    assert_eq!(view.previous, [10.0, 64.0, -3.5]);
    assert_eq!((view.y_rot_o, view.y_rot), (45.0, 90.0));
    assert_eq!(view.eye_height, 0.5625);
    assert!(view.living.is_none(), "a boat has no camera distance");

    let view = entities.view(11).expect("an item frame is a camera");
    // `ItemFrame.createBoundingBox`: the block's centre pulled 0.46875 out of the
    // wall it hangs on (south: z - 0.46875), which `HangingEntity` makes its pos.
    assert_eq!(view.position, [2.5, 64.5, -4.96875]);
    assert_eq!((view.eye_height, view.y_rot), (0.0, 0.0));

    let view = entities.view(13).expect("primed TNT is a camera");
    assert_eq!(view.position, [4.5, 64.0, 7.5]);
    assert_eq!((view.eye_height, view.y_rot), (0.15, 135.0));

    // An id the level does not hold changes nothing.
    assert!(entities.view(10).is_none());
}

/// `ClientboundSetCameraPacket.getEntity` naming another player
/// (`/spectate <player>` on a server): the player entity is in the level's
/// mob list (`spawn_entity_body` makes a `RemotePlayer` a mob), so the
/// packet takes the camera and `Camera.alignWithEntity` reads the player's
/// interpolated position and head view, with its eyes at 1.62.
#[test]
fn a_server_camera_on_another_player_takes_the_view() {
    use horizon_client::mobs::Mob;
    // The player type the game itself builds (`perspective::server_player_type`).
    let kind = crate::game::perspective::server_player_type();
    let mut other = Mob::new(31, kind, Vec3::new(10.5, 64.0, -3.5), 45.0);
    other.previous = Vec3::new(10.0, 63.0, -3.5);
    other.head_yaw = 135.0;
    other.previous_head_yaw = 90.0;
    other.head_pitch = -20.0;
    let entities = CameraEntities {
        mobs: std::slice::from_ref(&other),
        stands: &[],
        boats: &[],
        frames: &[],
        tnts: &[],
        displays: &Default::default(),
        dropped: &[],
        orbs: &[],
        falling: &[],
        paintings: &[],
        cushions: &[],
        others: &[],
        carts: &[],
        bolts: &[],
        crystals: &[],
        breaths: &[],
        interactions: &Default::default(),
        remote_knots: &Default::default(),
        knots: &[],
        hook: None,
        remote_hooks: &[],
        tridents: &[],
        rockets: &[],
        ominous: &[],
        fangs: &[],
        projectiles: &[],
        thrown_potions: &[],
        clouds: &[],
        general: &[],
        dragons: &Default::default(),
    };

    assert!(entities.view(31).is_some(), "the level holds the player");
    let view = entities.view(31).expect("a player is a camera");
    assert_eq!(view.position, [10.5, 64.0, -3.5]);
    assert_eq!(view.previous, [10.0, 63.0, -3.5]);
    assert_eq!((view.y_rot_o, view.y_rot), (90.0, 135.0));
    assert_eq!(view.x_rot, -20.0);
    assert_eq!(view.eye_height, 1.62);
}

/// `HangingEntity.setDirection`: a frame turns `get2DDataValue() * 90` in yaw
/// (west 90, north 180, east 270), and on the ceiling or the floor
/// `-90 * getAxisDirection().getStep()` in pitch with no yaw.
#[test]
fn a_frame_camera_turns_with_its_facing() {
    let view = |facing| {
        let frame = frame(1, [0; 3], facing);
        let entities = CameraEntities {
            mobs: &[],
            stands: &[],
            boats: &[],
            frames: std::slice::from_ref(&frame),
            tnts: &[],
            displays: &Default::default(),
            dropped: &[],
            orbs: &[],
            falling: &[],
            paintings: &[],
            cushions: &[],
            others: &[],
            carts: &[],
            bolts: &[],
            crystals: &[],
            breaths: &[],
            interactions: &Default::default(),
            remote_knots: &Default::default(),
            knots: &[],
            hook: None,
            remote_hooks: &[],
            tridents: &[],
            rockets: &[],
            ominous: &[],
            fangs: &[],
            projectiles: &[],
            thrown_potions: &[],
            clouds: &[],
            general: &[],
            dragons: &Default::default(),
        };
        let view = entities.view(1).unwrap();
        (view.y_rot, view.x_rot)
    };
    assert_eq!(view(4), (90.0, 0.0));
    assert_eq!(view(2), (180.0, 0.0));
    assert_eq!(view(5), (270.0, 0.0));
    assert_eq!(view(1), (0.0, -90.0));
    assert_eq!(view(0), (0.0, 90.0));
}

/// Every other resident list resolves too, at its vanilla 26.3 eye height:
/// minecarts `sized(0.98F, 0.7F)` (0.595), falling blocks `sized(0.98F,
/// 0.98F)` (0.833), paintings `sized(0.5F, 0.5F)` (0.425) at their box
/// centre turned by facing, end crystals `sized(2.0F, 2.0F)` (1.7).
#[test]
fn a_server_camera_takes_carts_falling_blocks_paintings_and_crystals() {
    use crate::game::minecarts::{CartKind, Minecart};
    let mut cart = Minecart::new(41, CartKind::Rideable, Vec3::new(1.5, 64.0, 2.5));
    cart.previous = Vec3::new(1.0, 64.0, 2.5);
    cart.yaw = 135.0;
    cart.previous_yaw = 90.0;
    cart.pitch = -10.0;
    cart.previous_pitch = -5.0;
    let falling = crate::game::FallingBlock {
        size_answer: None,
        attachment_lifetime: Default::default(),
        rotation: [30.0, -20.0],
        join: Default::default(),
        id: 43,
        state: BlockStateId(7),
        start_pos: BlockPos::new(3, 72, -2),
        position: Vec3::new(3.5, 70.25, -1.5),
        previous: Vec3::new(3.5, 71.0, -1.5),
        velocity: Vec3::ZERO,
        age: 5,
        no_gravity: false,
        portal: Default::default(),
        drop_item: true,
        fall_distance: 0.0,
        on_ground: false,
        support: Default::default(),
        stuck: Vec3::ZERO,
        damage: horizon_client::falling_block::Damage::default(),
        saved: None,
    };
    let painting = Painting {
        size_answer: None,
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 47,
        pos: [2, 64, -5],
        facing: 2,
        variant: "minecraft:kebab".into(),
        width: 2,
        height: 1,
        check_interval: 0,
    };
    let crystal = crate::game::dragon::Crystal {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 53,
        position: Vec3::new(0.5, 65.0, 0.5),
        show_bottom: true,
        time: 7,
        beam: None,
        invulnerable: false,
        fire_ticks: 0,
        fall: (false, 0.0),
        motion: Vec3::ZERO,
        rotation: [45.0, -15.0],
    };
    let entities = CameraEntities {
        mobs: &[],
        stands: &[],
        boats: &[],
        frames: &[],
        tnts: &[],
        displays: &Default::default(),
        dropped: &[],
        orbs: &[],
        falling: std::slice::from_ref(&falling),
        paintings: std::slice::from_ref(&painting),
        cushions: &[],
        others: &[],
        carts: std::slice::from_ref(&cart),
        bolts: &[],
        crystals: std::slice::from_ref(&crystal),
        breaths: &[],
        interactions: &Default::default(),
        remote_knots: &Default::default(),
        knots: &[],
        hook: None,
        remote_hooks: &[],
        tridents: &[],
        rockets: &[],
        ominous: &[],
        fangs: &[],
        projectiles: &[],
        thrown_potions: &[],
        clouds: &[],
        general: &[],
        dragons: &Default::default(),
    };

    let view = entities.view(41).expect("a minecart is a camera");
    assert_eq!(view.position, [1.5, 64.0, 2.5]);
    assert_eq!((view.y_rot_o, view.y_rot, view.x_rot_o, view.x_rot), (90.0, 135.0, -5.0, -10.0));
    assert!((view.eye_height - 0.595).abs() < 1e-6, "{}", view.eye_height);

    let view = entities.view(43).expect("a falling block is a camera");
    assert_eq!(view.position, [3.5, 70.25, -1.5]);
    assert_eq!((view.y_rot, view.x_rot), (30.0, -20.0));
    assert!((view.eye_height - 0.833).abs() < 1e-6, "{}", view.eye_height);

    let view = entities.view(47).expect("a painting is a camera");
    // North-facing at [2, 64, -5], 2 wide: the box centre pulled 0.46875
    // north of the block centre and half its width west (`bounds`).
    assert_eq!(view.position, [2.0, 64.5, -4.03125]);
    assert_eq!((view.eye_height, view.y_rot, view.x_rot), (0.425, 180.0, 0.0));

    let view = entities.view(53).expect("an end crystal is a camera");
    assert_eq!(view.position, [0.5, 65.0, 0.5]);
    assert_eq!((view.y_rot, view.x_rot), (45.0, -15.0));
    assert_eq!(view.eye_height, 1.7);
}

/// Dropped items (`eyeHeight(0.2125F)`), experience orbs (0.425 of their
/// 0.5 box), interactions (0.85 of their synced height) and kept compounds
/// (an eye of ender's 0.2125, a marker's nothing) resolve as cameras too.
#[test]
fn a_server_camera_takes_items_orbs_interactions_and_others() {
    use horizon_client::entities::ExperienceOrb;
    use horizon_protocol::entity_data::Value;
    let mut item = ItemEntity::new(
        51,
        ItemStack::new("minecraft:stone", 1),
        Vec3::new(1.5, 64.0, 2.5),
        Vec3::ZERO,
        0.0,
    );
    item.rotation = [70.0, -30.0];
    item.previous = Vec3::new(1.0, 64.0, 2.5);
    let orb = ExperienceOrb::new(59, Vec3::new(-2.5, 65.0, 4.5), Vec3::ZERO, 3);
    let mut interaction = crate::game::interactions::RemoteInteraction::new([6.5, 63.0, -1.5]);
    interaction.metadata(&[(9, 0, Value::Float(2.2))]);
    let eye = crate::game::commands::OtherEntity {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 61,
        kind: "minecraft:eye_of_ender".into(),
        position: Vec3::new(8.5, 66.0, 8.5),
        yaw: 10.0,
        pitch: -80.0,
        item_transformation: None,
        interaction: None,
        knot_check: None,
        eye: None,
    };
    let marker = crate::game::commands::OtherEntity {
        kind: "minecraft:marker".into(),
        id: 67,
        ..eye.clone()
    };
    let interactions = std::collections::HashMap::from([(71, interaction)]);
    let entities = CameraEntities {
        mobs: &[],
        stands: &[],
        boats: &[],
        frames: &[],
        tnts: &[],
        displays: &Default::default(),
        dropped: std::slice::from_ref(&item),
        orbs: std::slice::from_ref(&orb),
        falling: &[],
        paintings: &[],
        cushions: &[],
        others: &[eye, marker],
        carts: &[],
        bolts: &[],
        crystals: &[],
        breaths: &[],
        interactions: &interactions,
        remote_knots: &Default::default(),
        knots: &[],
        hook: None,
        remote_hooks: &[],
        tridents: &[],
        rockets: &[],
        ominous: &[],
        fangs: &[],
        projectiles: &[],
        thrown_potions: &[],
        clouds: &[],
        general: &[],
        dragons: &Default::default(),
    };

    let view = entities.view(51).expect("a dropped item is a camera");
    assert_eq!(view.position, [1.5, 64.0, 2.5]);
    assert_eq!((view.y_rot, view.x_rot), (70.0, -30.0));
    assert_eq!(view.eye_height, 0.2125);

    let view = entities.view(59).expect("an experience orb is a camera");
    assert_eq!(view.position, [-2.5, 65.0, 4.5]);
    assert_eq!(view.eye_height, 0.425);

    let view = entities.view(71).expect("an interaction is a camera");
    assert_eq!(view.position, [6.5, 63.0, -1.5]);
    assert!((view.eye_height - 1.87).abs() < 1e-6, "{}", view.eye_height);

    let view = entities.view(61).expect("an eye of ender is a camera");
    assert_eq!((view.y_rot, view.x_rot), (10.0, -80.0));
    assert_eq!(view.eye_height, 0.2125);

    let view = entities.view(67).expect("a marker is a camera");
    assert_eq!(view.eye_height, 0.0);
}

/// `Camera.alignWithEntity`'s sleeping branch: a sleeping villager's view
/// turns to its bed (`toYRot` 180 for the north-facing bed it lies in,
/// `extra.ints[1]` 1), a sleeping player's to its bed's (west, 90), a
/// sleeping fox's to nothing (no bed), and an awake mob's not at all.
#[test]
fn a_sleeping_mob_holds_the_camera_asleep() {
    use horizon_client::mobs::Mob;
    fn mob(species: Species, id: &str) -> Mob {
        let mut kind =
            std::sync::Arc::try_unwrap(crate::game::perspective::server_player_type())
                .expect("a fresh player type");
        kind.species = species;
        kind.id = id.into();
        Mob::new(31, std::sync::Arc::new(kind), Vec3::new(10.5, 64.0, -3.5), 45.0)
    }

    let mut villager = mob(Species::Villager, "minecraft:villager");
    villager.extra.ints[1] = 1;
    let view = mob_camera_entity(&villager);
    assert_eq!(
        view.living.expect("a villager is living").sleeping,
        Some(Some(180.0))
    );

    let mut player = mob(Species::Zombie, "minecraft:player");
    player.extra.ints[1] = 3;
    let view = mob_camera_entity(&player);
    assert_eq!(
        view.living.expect("a player is living").sleeping,
        Some(Some(90.0))
    );

    let mut fox = mob(Species::Fox, "minecraft:fox");
    fox.extra.ints[0] = horizon_client::mobs::fox::SLEEPING;
    let view = mob_camera_entity(&fox);
    assert_eq!(view.living.expect("a fox is living").sleeping, Some(None));

    let awake = mob(Species::Villager, "minecraft:villager");
    let view = mob_camera_entity(&awake);
    assert_eq!(view.living.expect("a villager is living").sleeping, None);
}

/// `EnderDragon.createAttributes` sets `CAMERA_DISTANCE` 16.0, not the 4.0
/// living default, beside the default scale; its eyes are at `sized(16.0F,
/// 8.0F)`'s default 6.8. The dragon is living, so a detached view backs off
/// along its yaw.
#[test]
fn an_ender_dragon_holds_the_camera_at_its_own_distance() {
    let mut dragon = crate::game::dragon::Dragon::new(Vec3::new(0.5, 80.0, 0.5), 90.0, 7);
    dragon.id = 91;
    dragon.previous_yaw = 45.0;
    let view = dragon_camera_entity(&dragon);
    assert_eq!(view.position, [0.5, 80.0, 0.5]);
    assert_eq!((view.y_rot_o, view.y_rot), (45.0, 90.0));
    assert_eq!(view.eye_height, 6.8);
    let living = view.living.expect("the dragon is living");
    assert_eq!(living.camera_distance, 16.0);
    assert_eq!(living.scale, 1.0);
}

/// `Hud.updateVignetteBrightness` reads the camera entity's eye
/// (`getCameraEntity().getEyeY()`): while a server camera holds another
/// entity the vignette eases from that entity's eyes, and naming the player
/// itself puts the view — and the eye — back on the player. The player's
/// chunk is unlit and the spectated creeper's is full sky, so the vignette
/// tick itself (not only `camera_eye_position`) discriminates the two eyes:
/// from 0.5 a tick moves toward 1 at the player and toward 0 while spectating.
#[test]
#[ignore = "daily"]
fn the_camera_eye_is_the_spectated_entitys_while_spectating() {
    use crate::chunk::{Chunk, Light, Section};
    use crate::game::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::packets::play::{self, Clientbound as C};
    use std::sync::Arc;

    with_client_game(|game| {
        let _server = logged_client(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        // Two light levels: the player's chunk section (y 0..15) packed 0, the
        // creeper's chunk section (y 64..79) full sky, at noon (no sky darkening).
        let mut dark = Chunk::empty(0, 0);
        dark.sections[4] = Arc::new(Section {
            light: Light::Uniform(0),
            ..Default::default()
        });
        game.world.chunks.insert((0, 0), Arc::new(dark));
        let mut bright = Chunk::empty(2, 0);
        bright.sections[8] = Arc::new(Section {
            light: Light::Uniform(0xF0),
            ..Default::default()
        });
        game.world.chunks.insert((2, 0), Arc::new(bright));
        game.world.day_time = 6000;
        let tick_vignette = |game: &mut crate::game::Game<'_>| {
            game.screen_fx.vignette_brightness = 0.5;
            game.tick_frame_visuals(true);
            game.screen_fx.vignette_brightness
        };
        let player_eye = game.eye_position().expect("the local player");
        assert_eq!(
            game.camera_eye_position(),
            Some(player_eye),
            "no server camera: the player's own eye"
        );
        let at_player = tick_vignette(game);
        assert!(
            (at_player - 0.505).abs() < 1e-6,
            "unlit player's eye eases the vignette up: {at_player}"
        );

        let kind = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:creeper")
            .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 31,
            uuid: 31,
            kind,
            position: [32.0, 64.0, 12.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        game.remote_set_camera(31);
        let eye = game.camera_eye_position().expect("the spectated creeper");
        assert_eq!((eye[0], eye[2]), (32.0, 12.0), "the creeper's column");
        assert!(eye[1] > 64.0, "above its feet by its eye height: {eye:?}");
        assert_ne!(eye, player_eye, "not the local player's eye");
        let spectating = tick_vignette(game);
        assert!(
            (spectating - 0.495).abs() < 1e-6,
            "full-sky creeper eye eases the vignette down: {spectating}"
        );

        game.remote_set_camera(7);
        assert_eq!(
            game.camera_eye_position(),
            Some(player_eye),
            "the camera naming the player itself returns to the player's eye"
        );
        let returned = tick_vignette(game);
        assert!(
            (returned - 0.505).abs() < 1e-6,
            "back on the player the vignette eases up again: {returned}"
        );
    });
}
