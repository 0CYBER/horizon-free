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
    let (mut tnt, _) = PrimedTnt::new_with_uuid(id, at);
    tnt.rotation = [135.0, 0.0];
    tnt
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
    let falling = Box::new(crate::game::FallingBlock {
        random: crate::game::FallingBlock::initial_random().0,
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
        touched_water: false,
        damage: horizon_client::falling_block::Damage::default(),
        saved: None,
    });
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
    assert_eq!(
        (view.y_rot_o, view.y_rot, view.x_rot_o, view.x_rot),
        (90.0, 135.0, -5.0, -10.0)
    );
    assert!(
        (view.eye_height - 0.595).abs() < 1e-6,
        "{}",
        view.eye_height
    );

    let view = entities.view(43).expect("a falling block is a camera");
    assert_eq!(view.position, [3.5, 70.25, -1.5]);
    assert_eq!((view.y_rot, view.x_rot), (30.0, -20.0));
    assert!(
        (view.eye_height - 0.833).abs() < 1e-6,
        "{}",
        view.eye_height
    );

    let view = entities.view(47).expect("a painting is a camera");
    // North-facing at [2, 64, -5], 2 wide: the box centre pulled 0.46875
    // north of the block centre and half its width west (`bounds`).
    assert_eq!(view.position, [2.0, 64.5, -4.03125]);
    assert_eq!(
        (view.eye_height, view.y_rot, view.x_rot),
        (0.425, 180.0, 0.0)
    );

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
        let mut kind = std::sync::Arc::try_unwrap(crate::game::perspective::server_player_type())
            .expect("a fresh player type");
        kind.species = species;
        kind.id = id.into();
        Mob::new(
            31,
            std::sync::Arc::new(kind),
            Vec3::new(10.5, 64.0, -3.5),
            45.0,
        )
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
    // A sleeping position with no bed at it: asleep, with no bed to turn to.
    player.extra.ints[1] = horizon_client::mobs::villager::bed_facing_code(None);
    let view = mob_camera_entity(&player);
    assert_eq!(
        view.living.expect("a player is living").sleeping,
        Some(None)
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

/// `LivingEntity.recreateFromPacket` and `Camera.alignWithEntity`: a server's camera on an armor
/// stand looks along the pitch it spawned with, then the one it is sent, from eyes at its
/// `minecraft:scale`, and F5 backs off its own `minecraft:camera_distance`.
#[test]
#[ignore = "daily"]
fn a_stand_camera_takes_its_pitch_scale_and_distance() {
    use crate::game::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_protocol::packets::play::{self, Clientbound as C};

    with_client_game(|game| {
        let _server = logged_client(game);
        let builtin = &game.remote.as_ref().unwrap().builtin;
        let id = |registry: &str, name: &str| builtin.get(registry).unwrap().id(name).unwrap();
        let kind = id("minecraft:entity_type", "minecraft:armor_stand");
        let values =
            [("minecraft:scale", 0.5), ("minecraft:camera_distance", 0.0)].map(|(name, base)| {
                play::AttributeSnapshot {
                    attribute: id("minecraft:attribute", name),
                    base,
                    modifiers: Vec::new(),
                }
            });
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 31,
            uuid: 31,
            kind,
            position: [0.0, 64.0, 0.0],
            velocity: [0.0; 3],
            pitch: 32,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        game.handle_packet(C::UpdateAttributes(play::UpdateAttributes {
            id: 31,
            values: values.into(),
        }))
        .unwrap();
        game.remote_set_camera(31);
        let view = game.spectated_camera_snapshot().unwrap();
        assert_eq!((view.x_rot_o, view.x_rot), (45.0, 45.0));
        assert_eq!(view.eye_height, 1.7775 * 0.5);
        let living = view.living.unwrap();
        assert_eq!((living.scale, living.camera_distance), (0.5, 0.0));

        // 135 degrees is past vertical: `Entity.setXRot` stops at 90.
        for (sent, pitch) in [(-64, -90.0), (96, 90.0)] {
            game.handle_packet(C::MoveEntityRot(play::MoveEntityRot(play::MoveEntity {
                id: 31,
                delta: None,
                rotation: Some((0, sent)),
                on_ground: false,
            })))
            .unwrap();
            for _ in 0..10 {
                game.tick_remote_entities(true);
            }
            let view = game.spectated_camera_snapshot().unwrap();
            assert_eq!((view.x_rot_o, view.x_rot), (pitch, pitch));
        }
    });
}

/// Minecraft.pick and Hud.extractCrosshair with a spear and an attached camera.
#[test]
#[ignore = "daily"]
fn the_spear_indicator_tests_a_camera_pick_against_the_players_reach() {
    use crate::chunk::Chunk;
    use crate::game::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::motion::PlayerMotion;
    use horizon_protocol::packets::play::{self, Clientbound as C};
    use std::sync::Arc;

    with_client_game(|game| {
        let _server = logged_client(game);
        game.creative = false;
        let start = Vec3::new(2.5, 64.0, 3.5);
        game.player = Some(PlayerMotion::new(game.motion, start).unwrap());
        game.previous_position = start;
        game.yaw = 0.0;
        game.pitch = 0.0;
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

        let kinds = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap();
        let creeper = kinds.id("minecraft:creeper").unwrap();
        let player = kinds.id("minecraft:player").unwrap();
        let tnt = kinds.id("minecraft:tnt").unwrap();
        let stand = kinds.id("minecraft:armor_stand").unwrap();
        let add = |game: &mut crate::game::Game<'_>, id, kind, position| {
            game.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position,
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
        };
        let remove = |game: &mut crate::game::Game<'_>, ids| {
            game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids }))
                .unwrap();
        };
        let check = |game: &crate::game::Game<'_>, case: &str, expected: bool| {
            let indicator = game.crosshair_living();
            println!("spear-camera: {case} {}", indicator == Some(true));
            assert_eq!(indicator, expected.then_some(true), "{case}");
        };

        add(game, 30, creeper, [2.5, 64.0, 6.75]);
        check(game, "local", true);
        add(game, 31, creeper, [0.5, 64.0, 3.5]);
        game.remote_set_camera(31);
        check(game, "other_ray", false);

        // Inside the camera's reduced mob range. The player sees the hit
        // from farther away, within the local spear's range.
        add(game, 32, creeper, [0.5, 64.0, 5.5]);
        check(game, "near", true);
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        game.world.set(0, 65, 4, stone).unwrap();
        check(game, "wall", false);
        game.world.set(0, 65, 4, air).unwrap();
        check(game, "unblocked", true);

        game.player.as_mut().unwrap().position.x = -12.0;
        check(game, "far_player", false);
        game.player.as_mut().unwrap().position = start;
        remove(game, vec![32]);
        // Inside the minimum range of the camera's spear ray, so the plain
        // pick supplies the point. The local player is still far enough away.
        add(game, 33, creeper, [0.5, 64.0, 4.12]);
        check(game, "fallback", true);

        remove(game, vec![33]);
        // The target is beyond both a plain pick and a mob's half reach.
        // A forward motion packet extends only the camera's spear ray.
        add(game, 34, creeper, [0.5, 64.0, 7.25]);
        check(game, "stationary", false);
        game.handle_packet(C::SetEntityMotion(play::SetEntityMotion {
            id: 31,
            velocity: [0.0, 0.0, 1.5],
        }))
        .unwrap();
        check(game, "moving", true);

        // A remote player's game mode sets the camera ray's maximum, even
        // though the player holding the spear stays in survival.
        let info = |game: &mut crate::game::Game<'_>, mode| {
            game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: if mode == 0 { 5 } else { 4 },
                entries: vec![play::PlayerInfo {
                    uuid: 40,
                    name: (mode == 0).then(|| "Camera".into()),
                    game_mode: Some(mode),
                    ..Default::default()
                }],
            }))
            .unwrap();
        };
        game.player.as_mut().unwrap().position = Vec3::new(2.5, 64.0, 5.5);
        info(game, 0);
        add(game, 40, player, [4.5, 64.0, 3.5]);
        game.remote_set_camera(40);
        add(game, 35, creeper, [4.5, 64.0, 8.75]);
        check(game, "survival_camera", false);
        info(game, 1);
        check(game, "creative_camera", true);

        // A box entirely before the minimum cannot hide the target. At
        // range, both a living target and an obstruction can be grazed.
        add(game, 38, tnt, [4.5, 65.0, 4.5]);
        check(game, "inside_minimum", true);
        remove(game, vec![38]);
        add(game, 39, stand, [4.83, 64.0, 8.75]);
        remove(game, vec![35]);
        check(game, "stand_edge", true);
        remove(game, vec![39]);
        add(game, 35, creeper, [4.5, 64.0, 8.75]);
        add(game, 41, tnt, [5.04, 65.0, 7.25]);
        check(game, "tnt_edge", false);
        remove(game, vec![41]);

        // Non-mobs beyond the ordinary pick participate in the same ray.
        add(game, 36, tnt, [4.5, 65.0, 7.25]);
        check(game, "occluded", false);
        remove(game, vec![35, 36]);
        add(game, 37, stand, [4.5, 64.0, 8.75]);
        check(game, "stand", true);
    });
}
