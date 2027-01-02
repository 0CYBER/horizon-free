use crate::game::{Audio, Options, Progress, Settings, load_resources};
use horizon_core::geometry::Vec3;

/// A game with resources but no level: a test pushes the mobs it needs
/// and drives the lead code alone.
fn game(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> super::Game<'_> {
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
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = super::Game::new(
        res,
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
    game.creative = false;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap(),
    );
    game
}

/// The centre of a mob's box: `Leashable.leashDistanceTo`'s own end.
fn centre(m: &horizon_client::mobs::Mob) -> glam::DVec3 {
    let b = m.bounds();
    let (lo, hi) = (b.min_position(), b.max_position());
    glam::DVec3::new(
        (lo.x + hi.x) / 2.0,
        (lo.y + hi.y) / 2.0,
        (lo.z + hi.z) / 2.0,
    )
}

/// `Entity.interact`: a lead held by any player cannot be taken with
/// another lead — only its holder can untie it.
#[test]
#[ignore = "daily"]
fn another_player_cannot_take_a_mobs_lead_with_a_lead() {
    use crate::items::ItemStack;
    use horizon_client::lan::playerdata::uuid_ints;
    use horizon_client::mobs::Mob;
    use horizon_client::mobs::leash::Holder as LeashHolder;

    let mut resources = None;
    let mut game = game(&mut resources);
    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    game.mobs
        .push(Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
    let other = uuid_ints(456);
    game.mobs[0].extra.leash = Some(LeashHolder::Player);
    game.mobs[0].extra.leash_player = Some(other);
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:lead", 1));
    game.lan_acting_uuid = Some(123); // a different player

    assert!(!game.interact_leash(0, "minecraft:lead"));
    assert_eq!(game.mobs[0].extra.leash, Some(LeashHolder::Player));
    assert_eq!(game.mobs[0].extra.leash_player, Some(other));
    assert!(
        game.inventory[game.selected].is_some(),
        "the other player's lead is not spent"
    );
    assert!(
        !game
            .dropped
            .iter()
            .any(|d| &*d.stack.item == "minecraft:lead")
    );
}

/// `Leashable.canHaveALeashAttachedTo` measures with the leashee's own
/// `leashSnapDistance`: a happy ghast's 16, a cow's default 12.
#[test]
#[ignore = "daily"]
fn a_lead_attaches_within_the_species_own_snap_distance() {
    use horizon_client::mobs::{Mob, Species};

    let mut resources = None;
    let mut game = game(&mut resources);
    for (id, kind, species) in [
        (1, "minecraft:happy_ghast", Species::HappyGhast),
        (2, "minecraft:cow", Species::Cow),
    ] {
        let kind = game.res.mob_types().get(kind).expect(kind).clone();
        game.mobs
            .push(Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
        assert_eq!(game.mobs.last().unwrap().species(), species);
    }
    let at = |index: usize, blocks: f64| {
        let c = centre(&game.mobs[index]);
        glam::DVec3::new(c.x + blocks, c.y, c.z)
    };
    assert!(
        game.can_attach_lead(0, at(0, 15.0)),
        "a happy ghast takes a lead 15 blocks out, as vanilla ties it"
    );
    assert!(
        !game.can_attach_lead(0, at(0, 17.0)),
        "past its 16-block snap distance it cannot be tied"
    );
    assert!(
        game.can_attach_lead(1, at(1, 11.0)),
        "a cow takes a lead inside the default distance"
    );
    assert!(
        !game.can_attach_lead(1, at(1, 13.0)),
        "a cow still snaps its lead past 12 blocks"
    );
}

/// `Entity.interact` with a lead: `setLeashedTo` → `LeashData.setLeashHolder`
/// forgets the holder a save named. A mob whose saved holder never loaded
/// keeps the player's lead past the 100-tick deadline, and no second lead
/// falls from the forgotten one.
#[test]
#[ignore = "daily"]
fn a_player_lead_replaces_a_saved_holder_that_never_loaded() {
    use horizon_client::mobs::{
        Mob,
        leash::{Holder, Pending},
    };

    let mut resources = None;
    let mut game = game(&mut resources);
    let kind = game
        .res
        .mob_types()
        .get("minecraft:cow")
        .expect("cow")
        .clone();
    let mut cow = Mob::new(1, kind, Vec3::new(1.5, 64.0, 0.5), 0.0);
    cow.extra.leash_pending = Some(Pending::Uuid([9, 9, 9, 9]));
    game.mobs.push(cow);
    game.inventory[game.selected] = Some(super::ItemStack::new("minecraft:lead", 1));

    assert!(game.interact_leash(0, "minecraft:lead"));
    assert_eq!(game.mobs[0].extra.leash, Some(Holder::Player));
    assert!(game.inventory[game.selected].is_none(), "the lead is spent");
    game.mobs[0].age = 101;
    game.tick_leads();
    assert_eq!(game.mobs[0].extra.leash, Some(Holder::Player));
    assert!(
        !game
            .dropped
            .iter()
            .any(|d| &*d.stack.item == "minecraft:lead"),
        "the forgotten holder drops no second lead"
    );
}

/// `Leashable.setLeashedTo` ends `if (entity.isPassenger()) entity.stopRiding()`:
/// a lead put on a mob riding in a boat puts the mob off the boat, as the
/// mod handle path already did — here through the in-game attach.
#[test]
#[ignore = "daily"]
fn a_lead_attach_dismounts_a_passenger_mob() {
    use horizon_client::mobs::{Mob, leash::Holder};

    let mut resources = None;
    let mut game = game(&mut resources);
    let kind = game
        .res
        .mob_types()
        .get("minecraft:cow")
        .expect("cow")
        .clone();
    let mut cow = Mob::new(1, kind, Vec3::new(1.5, 64.0, 0.5), 0.0);
    cow.extra.mount = Some(9);
    cow.extra.passenger = true;
    game.mobs.push(cow);
    game.boats.push(super::super::boats::Boat::new(
        9,
        "oak".into(),
        Vec3::new(1.5, 64.0, 0.5),
        0.0,
    ));
    game.inventory[game.selected] = Some(super::ItemStack::new("minecraft:lead", 1));

    assert!(game.interact_leash(0, "minecraft:lead"));
    assert_eq!(game.mobs[0].extra.leash, Some(Holder::Player));
    assert_eq!(
        game.mobs[0].extra.mount, None,
        "attach dismounts the passenger, as vanilla's setLeashedTo does"
    );
}

/// `Entity.interact` ties leads only to a `Leashable`, and a mannequin is none: a lead does not
/// take it, a sneaking player's led cow stays in hand, and a saved `leash` is not read. One that a
/// mod tied stays on it through a save.
#[test]
#[ignore = "daily"]
fn no_lead_goes_on_a_mannequin() {
    use horizon_client::entity_nbt::{mob_from_nbt, mob_to_nbt};
    use horizon_client::mobs::{
        Mob,
        leash::{Holder, Pending, remove_saved},
    };
    use horizon_core::nbt::Tag;

    let mut resources = None;
    let mut game = game(&mut resources);
    let types = game.res.mob_types();
    let [mannequin, cow] =
        ["mannequin", "cow"].map(|kind| types[&format!("minecraft:{kind}")].clone());
    let mannequin = Mob::new(1, mannequin, Vec3::new(1.5, 64.0, 0.5), 0.0);
    let mut tag = mob_to_nbt(&mannequin, [0, 0, 0, 1], None, None, |_| None);
    let Tag::Compound(fields) = &mut tag else {
        unreachable!()
    };
    fields.insert("leash".into(), Tag::IntArray(vec![3, 64, 0]));
    let loaded = mob_from_nbt(&tag, types, 1, None).unwrap();
    assert_eq!(loaded.extra.leash_pending, None);

    game.mobs.push(loaded);
    game.inventory[game.selected] = Some(super::ItemStack::new("minecraft:lead", 1));
    assert!(!game.interact_leash(0, "minecraft:lead"));
    assert_eq!(game.mobs[0].extra.leash, None);
    assert!(game.inventory[game.selected].is_some(), "the lead is kept");

    let mut cow = Mob::new(2, cow, Vec3::new(2.5, 64.0, 0.5), 0.0);
    cow.extra.leash = Some(Holder::Player);
    cow.extra.leash_player = Some(game.acting_player_uuid());
    game.mobs.push(cow);
    game.keys.insert(winit::keyboard::KeyCode::ShiftLeft);
    assert!(!game.interact_leash(0, "minecraft:lead"));
    assert_eq!(game.mobs[1].extra.leash, Some(Holder::Player));

    let fence = [3, 64, 0];
    game.mobs[0].extra.leash = Some(Holder::Knot(fence));
    game.put_leash(&game.mobs[0], &mut tag);
    let loaded = mob_from_nbt(&tag, game.res.mob_types(), 1, None).unwrap();
    assert_eq!(loaded.extra.leash_pending, Some(Pending::Knot(fence)));

    // `Entity.removeAfterChangingDimensions` leaves the lead behind.
    let Tag::Compound(fields) = &mut tag else {
        unreachable!()
    };
    remove_saved(fields);
    let arrived = mob_from_nbt(&tag, game.res.mob_types(), 1, None).unwrap();
    assert_eq!(arrived.extra.leash_pending, None);
}
