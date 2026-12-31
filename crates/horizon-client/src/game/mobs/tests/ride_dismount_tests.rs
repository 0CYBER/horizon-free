//! `/ride`: mounting keeps the rider's view (`ServerPlayer.startRiding`
//! teleports with `Relative.ROTATION`), a mob that boards a mount after its
//! player takes the seat after the player (`Entity.addPassenger` puts a player
//! first), and getting off follows the vehicle's own
//! `getDismountLocationForPassenger`.
use super::*;
use horizon_client::mobs::riders;

/// A stone floor whose top is y 64, and the blocks listed above it.
struct Ground {
    solid: Vec<[i32; 3]>,
    lava: Vec<[i32; 3]>,
}

impl Ground {
    fn with(blocks: &[[i32; 3]]) -> Self {
        Self::with_lava(blocks, &[])
    }
    fn with_lava(blocks: &[[i32; 3]], lava: &[[i32; 3]]) -> Self {
        Self {
            solid: blocks.to_vec(),
            lava: lava.to_vec(),
        }
    }
    fn solid(&self, p: [i32; 3]) -> bool {
        p[1] == 63 || self.solid.contains(&p)
    }
}

impl DismountWorld for Ground {
    fn lava(&self, p: [i32; 3]) -> bool {
        self.lava.contains(&p)
    }
    fn water(&self, _: [i32; 3]) -> bool {
        false
    }
    /// `BlockGetter.getBlockFloorHeight`: a full block is its own top, the
    /// block above one is the floor at 0, and air over air has none.
    fn floor_height(&self, p: [i32; 3]) -> f64 {
        if self.solid(p) {
            1.0
        } else if self.solid([p[0], p[1] - 1, p[2]]) {
            0.0
        } else {
            f64::NEG_INFINITY
        }
    }
    fn can_dismount_to(&self, bounds: Aabb) -> bool {
        let (lo, hi) = (bounds.min_position(), bounds.max_position());
        let cells = |a: f64, b: f64| a.floor() as i32..=(b - 1.0e-7).floor() as i32;
        !cells(lo.x, hi.x)
            .any(|x| cells(lo.y, hi.y).any(|y| cells(lo.z, hi.z).any(|z| self.solid([x, y, z]))))
    }
}

/// A mount of `species`, `width` wide and `height` tall, standing at `at`.
fn mount(species: Species, width: f32, height: f64, at: [f64; 3], yaw: f32) -> Mount {
    let half = f64::from(width) / 2.0;
    Mount {
        species,
        position: Vec3::new(at[0], at[1], at[2]),
        bounds: Aabb::new(
            Vec3::new(at[0] - half, at[1], at[2] - half),
            Vec3::new(at[0] + half, at[1] + height, at[2] + half),
        ),
        width,
        yaw,
    }
}

/// A right-handed player facing `yaw`.
fn player(yaw: f32) -> Rider {
    Rider {
        yaw,
        width: 0.6,
        poses: DISMOUNT_POSES
            .iter()
            .map(|&pose| (pose, pose.dimensions(1.0)))
            .collect(),
        main_arm_left: false,
    }
}

/// `Entity.getDismountLocationForPassenger`: a zombie has no rule of its own,
/// so the rider comes out on top of its box, not beside it.
#[test]
fn getting_off_a_zombie_lands_on_its_top() {
    let zombie = mount(Species::Zombie, 0.6, 1.95, [0.5, 64.0, 0.5], 0.0);
    let (at, pose) = dismount_location(&zombie, &player(0.0), &Ground::with(&[]));
    assert_eq!(at, Vec3::new(0.5, 64.0 + 1.95, 0.5));
    assert_eq!(pose, None);
}

/// `AbstractHorse.getDismountLocationForPassenger`: a block in the main hand's
/// column sends the rider up onto it, not round to the other side.
#[test]
fn getting_off_a_horse_steps_up_on_its_main_hand_side() {
    let width = 1.4f32;
    let horse = mount(Species::Horse, width, 1.6, [0.5, 64.0, 0.5], 0.0);
    let ground = Ground::with(&[[-1, 64, 0]]);
    let (at, pose) = dismount_location(&horse, &player(0.0), &ground);
    // Right hand of a south-facing horse: one block west, at the edge of the
    // square its box spans.
    let step = escape_vector(f64::from(width), f64::from(0.6f32), 90.0);
    assert!((step.x + 1.000_005).abs() < 1.0e-6, "{step:?}");
    assert!(step.z.abs() < 1.0e-6, "{step:?}");
    assert_eq!(at, Vec3::new(0.5 + step.x, 65.0, 0.5 + step.z));
    assert_eq!(pose, Some(Pose::Standing));
}

/// A mob rider: standing only (`LivingEntity.getDismountPoses`), in a
/// 0.6-wide box.
fn mob_rider(yaw: f32) -> Rider {
    Rider {
        yaw,
        width: 0.6,
        poses: vec![(Pose::Standing, Pose::Standing.dimensions(1.0))],
        main_arm_left: false,
    }
}

/// `Strider.getDismountLocationForPassenger` for a mob passenger: the lava
/// over the straight-ahead column is skipped, and the rider takes the
/// standing pose that fits elsewhere.
#[test]
fn a_mob_getting_off_a_strider_avoids_the_lava() {
    let strider = mount(Species::Strider, 0.9, 0.9, [0.5, 64.0, 0.5], 0.0);
    let (at, pose) = dismount_location(&strider, &mob_rider(0.0), &Ground::with(&[]));
    assert_eq!(at, Vec3::new(0.5, 64.0, 1.5), "straight ahead on the floor");
    assert_eq!(pose, Some(Pose::Standing));

    let lava = Ground::with_lava(&[], &[[0, 64, 1]]);
    let (at, pose) = dismount_location(&strider, &mob_rider(0.0), &lava);
    assert_ne!(at, Vec3::new(0.5, 64.0, 1.5), "not into the lava");
    assert_eq!(at.y, 64.0);
    assert_eq!(pose, Some(Pose::Standing));
}

/// `AbstractHorse.getDismountLocationForPassenger` for a mob passenger: out
/// of the horse's box to the main hand's side, standing.
#[test]
fn a_mob_getting_off_a_horse_steps_out_at_its_side_standing() {
    let horse = mount(Species::Horse, 1.4, 1.6, [0.5, 64.0, 0.5], 0.0);
    let (at, pose) = dismount_location(&horse, &mob_rider(0.0), &Ground::with(&[]));
    let step = escape_vector(f64::from(1.4f32), f64::from(0.6f32), 90.0);
    assert_eq!(at, Vec3::new(0.5 + step.x, 64.0, 0.5 + step.z));
    assert_eq!(pose, Some(Pose::Standing));
}

/// `Animal.getDismountLocationForPassenger`: the blocks round the pig in its
/// own facing's order, at its own height.
#[test]
fn getting_off_a_pig_steps_to_the_block_beside_its_facing() {
    let pig = mount(Species::Pig, 0.9, 0.9, [0.5, 64.0, 0.5], 0.0);
    let ground = Ground::with(&[[-1, 64, 0]]);
    let (at, pose) = dismount_location(&pig, &player(0.0), &ground);
    // Facing south: the right-hand block is west and taken, so the left one.
    assert_eq!(at, Vec3::new(1.5, 64.0, 0.5));
    assert_eq!(pose, Some(Pose::Standing));
}

/// The local player standing at 8.5 64 8.5, able to run commands.
fn scene(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
}

const GHAST: &str = "0000ca3e-0000-0000-0000-000000000007";

/// Summons the happy ghast of `GHAST` at 8.5 64 8.5 and returns its id.
fn ghast(game: &mut Game<'_>) -> u32 {
    assert!(game.run_command(
        "summon minecraft:happy_ghast 8.5 64 8.5 {Tame:1b,NoAI:1b,UUID:[I;51774,0,0,7]}"
    ));
    let m = game
        .mobs
        .iter_mut()
        .find(|m| m.species() == Species::HappyGhast)
        .expect("the happy ghast");
    m.yaw = 0.0;
    m.id
}

/// `ServerPlayer.startRiding`: the teleport is `Relative.ROTATION` with no
/// delta, so the player's view is the one it had.
#[test]
fn a_ride_mount_keeps_the_players_view() {
    // No prepared resources (CI): nothing to run in.
    let mut resources = None;
    let Some(mut game) = super::tests::server_game(&mut resources) else {
        return;
    };
    scene(&mut game);
    let id = ghast(&mut game);
    game.yaw = 90.0;
    assert!(game.run_command(&format!("ride @s mount {GHAST}")));
    assert_eq!(game.riding, Some(id));
    assert_eq!(game.yaw, 90.0, "the mount's yaw is not the player's");
}

/// `HappyGhast.doPlayerRide` is `player.startRiding(this)` and nothing else,
/// so right-clicking a harnessed one keeps the view too (unlike a horse's
/// `AbstractHorse.doPlayerRide`, which turns the rider first).
#[test]
fn a_click_on_a_harnessed_ghast_keeps_the_players_view() {
    let mut resources = None;
    let Some(mut game) = super::tests::server_game(&mut resources) else {
        return;
    };
    scene(&mut game);
    let id = ghast(&mut game);
    let index = game
        .mobs
        .iter()
        .position(|m| m.id == id)
        .expect("the ghast");
    game.mobs[index]
        .extra
        .set_body(Some("minecraft:white_harness".into()));
    game.yaw = 90.0;
    assert!(game.interact_mount(index, "minecraft:air"));
    assert_eq!(game.riding, Some(id));
    assert_eq!(game.yaw, 90.0, "the ghast's yaw is not the player's");
}

/// `Entity.addPassenger`: the player is the first passenger, so the pig that
/// boards after it sits in the next seat.
#[test]
fn a_mob_that_boards_a_happy_ghast_after_its_player_takes_the_next_seat() {
    let mut resources = None;
    let Some(mut game) = super::tests::server_game(&mut resources) else {
        return;
    };
    scene(&mut game);
    let id = ghast(&mut game);
    assert!(game.run_command(&format!("ride @s mount {GHAST}")));
    assert!(game.run_command("summon minecraft:pig 4.5 64 8.5 {NoAI:1b}"));
    let pig = game
        .mobs
        .iter()
        .position(|m| m.species() == Species::Pig)
        .expect("the pig");
    game.mobs[pig].extra.mount = Some(id);
    game.position_riders();
    let (at, seat) = (game.mobs[pig].position, riders::happy_ghast_attachment(1));
    let ghast = game.mobs.iter().find(|m| m.id == id).unwrap().position;
    assert_eq!(at.x, ghast.x + seat[0], "the left seat, not the player's");
    assert_eq!(at.z, ghast.z + seat[2]);
    assert_ne!(at.z, ghast.z + riders::happy_ghast_attachment(0)[2]);
}

/// `HappyGhast.addPassenger` / `removePassenger` by `/ride`: the first mob
/// passenger aboard puts the goggles down, a second aboard plays nothing,
/// the first of two getting off plays nothing and keeps the ghast's home,
/// and the last one off puts the goggles up, forgets the home and holds the
/// ghast still — the same gates as clicking to ride, for a mob rider too.
#[test]
#[ignore = "daily"]
fn a_ride_mount_goggles_only_for_the_first_on_and_last_off() {
    let mut resources = None;
    let Some(mut game) = super::tests::server_game(&mut resources) else {
        return;
    };
    scene(&mut game);
    let id = ghast(&mut game);
    assert!(game.run_command("summon minecraft:pig 4.5 64 8.5 {NoAI:1b,UUID:[I;51774,0,0,8]}"));
    assert!(game.run_command("summon minecraft:pig 12.5 64 8.5 {NoAI:1b,UUID:[I;51774,0,0,9]}"));
    let pig1 = "0000ca3e-0000-0000-0000-000000000008";
    let pig2 = "0000ca3e-0000-0000-0000-000000000009";
    let heard = |count: &Game, what: &str| {
        count.audio.capture.as_ref().map_or(0, |sounds| {
            sounds.iter().filter(|s| s.event.ends_with(what)).count()
        })
    };
    let clear = |game: &mut Game| {
        if let Some(c) = game.audio.capture.as_mut() {
            c.clear();
        }
    };
    game.audio.capture = Some(Vec::new());
    // The first mob aboard: the goggles go down.
    assert!(game.run_command(&format!("ride {pig1} mount {GHAST}")));
    assert_eq!(
        heard(&game, "harness_goggles_down"),
        1,
        "goggles down for the first rider"
    );
    assert_eq!(heard(&game, "harness_goggles_up"), 0);
    // Give the ghast a home: only the last rider leaving forgets it.
    let home = ([8, 64, 8], 8);
    game.mobs
        .iter_mut()
        .find(|m| m.id == id)
        .expect("the ghast")
        .ai
        .home = Some(home);
    // A second mob aboard: no sound.
    clear(&mut game);
    assert!(game.run_command(&format!("ride {pig2} mount {GHAST}")));
    assert_eq!(
        heard(&game, "harness_goggles_down"),
        0,
        "no goggles down for a later rider"
    );
    // The first of the two gets off: no sound, home kept.
    clear(&mut game);
    assert!(game.run_command(&format!("ride {pig1} dismount")));
    assert_eq!(
        heard(&game, "harness_goggles_up"),
        0,
        "no goggles up while a rider stays"
    );
    assert_eq!(
        game.mobs
            .iter()
            .find(|m| m.id == id)
            .expect("the ghast")
            .ai
            .home,
        Some(home),
        "the home survives a dismount while a rider stays aboard"
    );
    // The last one off: the goggles go up, the home is forgotten, and the
    // ghast is held still for ten ticks.
    clear(&mut game);
    assert!(game.run_command(&format!("ride {pig2} dismount")));
    assert_eq!(
        heard(&game, "harness_goggles_up"),
        1,
        "goggles up when the last rider leaves"
    );
    let ghast = game.mobs.iter().find(|m| m.id == id).expect("the ghast");
    assert_eq!(
        ghast.ai.home, None,
        "the home is forgotten when the last rider leaves"
    );
    assert_eq!(
        ghast.extra.counter, 10,
        "removePassenger holds the ghast still"
    );
}

/// The goggles gates count everyone aboard (`isVehicle`), the host
/// included: a mob boarding a ghast the host already rides — by `/ride` —
/// plays no goggles-down, and its getting off plays no goggles-up and keeps
/// the ghast's home while the host stays aboard. Only the host's own
/// getting off, last, puts the goggles up.
#[test]
#[ignore = "daily"]
fn a_mob_boarding_a_ghast_the_host_rides_goggles_neither_way() {
    let mut resources = None;
    let Some(mut game) = super::tests::server_game(&mut resources) else {
        return;
    };
    scene(&mut game);
    let id = ghast(&mut game);
    assert!(game.run_command("summon minecraft:pig 4.5 64 8.5 {NoAI:1b,UUID:[I;51774,0,0,8]}"));
    let pig = "0000ca3e-0000-0000-0000-000000000008";
    let heard = |count: &Game, what: &str| {
        count.audio.capture.as_ref().map_or(0, |sounds| {
            sounds.iter().filter(|s| s.event.ends_with(what)).count()
        })
    };
    let clear = |game: &mut Game| {
        if let Some(c) = game.audio.capture.as_mut() {
            c.clear();
        }
    };
    game.audio.capture = Some(Vec::new());
    // The host boards first: the goggles go down for the first rider.
    assert!(game.run_command(&format!("ride @s mount {GHAST}")));
    assert_eq!(heard(&game, "harness_goggles_down"), 1);
    let home = ([8, 64, 8], 8);
    game.mobs
        .iter_mut()
        .find(|m| m.id == id)
        .expect("the ghast")
        .ai
        .home = Some(home);
    // A mob boards beside the host: no second goggles-down.
    clear(&mut game);
    assert!(game.run_command(&format!("ride {pig} mount {GHAST}")));
    assert_eq!(
        game.mobs
            .iter()
            .find(|m| m.species() == Species::Pig)
            .expect("the pig")
            .extra
            .mount,
        Some(id),
        "the pig is aboard beside the host"
    );
    assert_eq!(
        heard(&game, "harness_goggles_down"),
        0,
        "no goggles down beside the host"
    );
    // The mob gets off while the host stays: no goggles-up, home kept.
    clear(&mut game);
    assert!(game.run_command(&format!("ride {pig} dismount")));
    assert_eq!(
        heard(&game, "harness_goggles_up"),
        0,
        "no goggles up while the host stays"
    );
    assert_eq!(
        game.mobs
            .iter()
            .find(|m| m.id == id)
            .expect("the ghast")
            .ai
            .home,
        Some(home),
        "the home survives while the host stays aboard"
    );
    // The host gets off last: the goggles go up and the home is forgotten.
    clear(&mut game);
    assert!(game.run_command("ride @s dismount"));
    assert_eq!(
        heard(&game, "harness_goggles_up"),
        1,
        "goggles up when the last rider leaves"
    );
    assert_eq!(
        game.mobs
            .iter()
            .find(|m| m.id == id)
            .expect("the ghast")
            .ai
            .home,
        None,
        "the home is forgotten when the last rider leaves"
    );
}

/// A general row aboard counts for `isVehicle` too: a mob boarding a ghast
/// a row already rides plays no goggles-down, and its getting off plays no
/// goggles-up and keeps the ghast's home.
#[test]
#[ignore = "daily"]
fn a_general_row_aboard_a_ghast_blocks_both_goggles_edges() {
    use crate::game::general::GeneralRow;
    let mut resources = None;
    let Some(mut game) = super::tests::server_game(&mut resources) else {
        return;
    };
    scene(&mut game);
    let id = ghast(&mut game);
    assert!(game.run_command("summon minecraft:pig 4.5 64 8.5 {NoAI:1b,UUID:[I;51774,0,0,8]}"));
    let pig = "0000ca3e-0000-0000-0000-000000000008";
    game.resident_entities.general.rows.push(GeneralRow {
        id: 90_000,
        uuid: [0, 0, 0, 90],
        join: horizon_client::join_seq::JoinSeq::UNJOINED,
        type_slot: 0,
        position: Vec3::new(8.5, 64.0, 8.5),
        previous: Vec3::new(8.5, 64.0, 8.5),
        velocity: Vec3::ZERO,
        rotation: [0.0, 0.0],
        previous_rotation: [0.0, 0.0],
        on_ground: false,
        age: 0,
        dimensions_override: None,
        render_bounds_override: None,
        pickable_override: None,
        fall_distance: 0.0,
        payload_version: 1,
        payload_bytes: Vec::new(),
        custom_name: None,
        custom_name_visible: false,
        mount: Some(id),
        vehicle_order: 0,
        boarding_cooldown: 0,
        attachment_lifetime: Default::default(),
        base: Default::default(),
    });
    let heard = |count: &Game, what: &str| {
        count.audio.capture.as_ref().map_or(0, |sounds| {
            sounds.iter().filter(|s| s.event.ends_with(what)).count()
        })
    };
    let clear = |game: &mut Game| {
        if let Some(c) = game.audio.capture.as_mut() {
            c.clear();
        }
    };
    let home = ([8, 64, 8], 8);
    game.mobs
        .iter_mut()
        .find(|m| m.id == id)
        .expect("the ghast")
        .ai
        .home = Some(home);
    game.audio.capture = Some(Vec::new());
    assert!(game.run_command(&format!("ride {pig} mount {GHAST}")));
    assert_eq!(
        game.mobs
            .iter()
            .find(|m| m.species() == Species::Pig)
            .expect("the pig")
            .extra
            .mount,
        Some(id),
        "the pig is aboard beside the row"
    );
    assert_eq!(
        heard(&game, "harness_goggles_down"),
        0,
        "no goggles down beside the row"
    );
    clear(&mut game);
    assert!(game.run_command(&format!("ride {pig} dismount")));
    assert_eq!(
        heard(&game, "harness_goggles_up"),
        0,
        "no goggles up while the row stays"
    );
    assert_eq!(
        game.mobs
            .iter()
            .find(|m| m.id == id)
            .expect("the ghast")
            .ai
            .home,
        Some(home),
        "the home survives while the row stays aboard"
    );
}

/// A stone floor whose top is y 64 except at the `holes`, and the `boxes`
/// listed: each a cell with its collision box's bottom and top inside it (a
/// full block 0 to 1, a top slab 0.5 to 1, a fence 0 to 1.5).
struct Shore {
    boxes: Vec<([i32; 3], f64, f64)>,
    holes: Vec<[i32; 3]>,
}

impl Shore {
    fn shape(&self, p: [i32; 3]) -> Option<(f64, f64)> {
        if let Some(&(_, lo, hi)) = self.boxes.iter().find(|(at, ..)| *at == p) {
            return Some((lo, hi));
        }
        (p[1] == 63 && !self.holes.contains(&p)).then_some((0.0, 1.0))
    }
}

impl DismountWorld for Shore {
    fn lava(&self, _: [i32; 3]) -> bool {
        false
    }
    fn water(&self, _: [i32; 3]) -> bool {
        false
    }
    /// `BlockGetter.getBlockFloorHeight`: the block's top, or for an empty
    /// block the one below's top less 1 when that reaches into it.
    fn floor_height(&self, p: [i32; 3]) -> f64 {
        if let Some((_, top)) = self.shape(p) {
            return top;
        }
        match self.shape([p[0], p[1] - 1, p[2]]) {
            Some((_, top)) if top >= 1.0 => top - 1.0,
            _ => f64::NEG_INFINITY,
        }
    }
    fn can_dismount_to(&self, bounds: Aabb) -> bool {
        let (lo, hi) = (bounds.min_position(), bounds.max_position());
        let cells = |a: f64, b: f64| a.floor() as i32..=b.floor() as i32;
        !cells(lo.x, hi.x).any(|x| {
            cells(lo.y - 1.0, hi.y).any(|y| {
                cells(lo.z, hi.z).any(|z| {
                    self.shape([x, y, z]).is_some_and(|(bottom, top)| {
                        let (x, y, z) = (f64::from(x), f64::from(y), f64::from(z));
                        lo.x < x + 1.0
                            && hi.x > x
                            && lo.y < y + top
                            && hi.y > y + bottom
                            && lo.z < z + 1.0
                            && hi.z > z
                    })
                })
            })
        })
    }
}

/// A player facing east (+x) getting out of a boat on the floor at 0.5, 64,
/// 0.5: the spot ahead is out of the boat's box at x 1.772, in the cell at x 1.
fn boat_dismount_east(shore: &Shore) -> (Vec3, Option<Pose>) {
    let at = Vec3::new(0.5, 64.0, 0.5);
    let boat = crate::game::boats::Boat::new(1, "oak".into(), at, 0.0);
    boat_dismount_location(&boat, &player(-90.0), shore)
}

fn assert_ahead(at: Vec3, y: f64) {
    // (1.375f * SQRT_OF_TWO + 0.6 + 1e-5) / 2 out of the boat's centre.
    assert!((at.x - 1.772_27).abs() < 1.0e-4, "{at:?}");
    assert!((at.z - 0.5).abs() < 1.0e-6, "{at:?}");
    assert_eq!(at.y, y, "{at:?}");
}

/// `AbstractBoat.getDismountLocationForPassenger` steps out by the boat's own width,
/// so out of the box of one that a mod made three blocks wide.
#[test]
fn getting_out_of_a_boat_a_mod_widened_lands_outside_it() {
    let shore = Shore {
        boxes: Vec::new(),
        holes: Vec::new(),
    };
    let at = Vec3::new(0.5, 64.0, 0.5);
    let mut boat = crate::game::boats::Boat::new(1, "oak".into(), at, 0.0);
    let vanilla = boat.vanilla_dims();
    boat.size_answer = Some(horizon_client::pose::SizeAnswer {
        pose: Pose::Standing.into(),
        vanilla,
        size: Some([3.0, vanilla[1], vanilla[2]]),
    });
    let (out, pose) = boat_dismount_location(&boat, &player(-90.0), &shore);
    // (3.0f * SQRT_OF_TWO + 0.6 + 1e-5) / 2 out of the boat's centre.
    assert!((out.x - 2.921_33).abs() < 1.0e-4, "{out:?}");
    assert_eq!((out.y, pose), (64.0, Some(Pose::Standing)));
}

/// `AbstractBoat.getDismountLocationForPassenger` keeps the block below the
/// boat's top as a second spot: over a one-block drop the rider lands below.
#[test]
fn getting_out_of_a_boat_over_a_step_down_lands_on_the_lower_block() {
    let shore = Shore {
        boxes: vec![([1, 62, 0], 0.0, 1.0), ([2, 62, 0], 0.0, 1.0)],
        holes: vec![[1, 63, 0], [2, 63, 0]],
    };
    let (at, pose) = boat_dismount_east(&shore);
    assert_ahead(at, 63.0);
    assert_eq!(pose, Some(Pose::Standing));
}

/// `getBlockFloorHeight` of the empty cell over a fence is the fence's top
/// less one, so the rider stands on the fence at 64.5.
#[test]
fn getting_out_of_a_boat_beside_a_fence_lands_on_the_fence() {
    let shore = Shore {
        boxes: vec![([1, 63, 0], 0.0, 1.5)],
        holes: Vec::new(),
    };
    let (at, pose) = boat_dismount_east(&shore);
    assert_ahead(at, 64.5);
    assert_eq!(pose, Some(Pose::Standing));
}

/// `canDismountTo` in each of `Player.getDismountPoses`: under a top slab a
/// block up the rider gets out crouching, and with no room for any pose
/// stays on top of the boat.
#[test]
fn getting_out_of_a_boat_under_an_overhang_crouches_or_stays_on_the_boat() {
    let shore = Shore {
        boxes: vec![([1, 65, 0], 0.5, 1.0)],
        holes: Vec::new(),
    };
    let (at, pose) = boat_dismount_east(&shore);
    assert_ahead(at, 64.0);
    assert_eq!(pose, Some(Pose::Crouching));

    // A wall a block up where the rider's box reaches, in every pose.
    let shore = Shore {
        boxes: vec![([2, 64, 0], 0.0, 1.0)],
        holes: Vec::new(),
    };
    let (at, pose) = boat_dismount_east(&shore);
    assert_eq!(at, Vec3::new(0.5, 64.5625, 0.5), "on top of the boat");
    assert_eq!(pose, None);
}
