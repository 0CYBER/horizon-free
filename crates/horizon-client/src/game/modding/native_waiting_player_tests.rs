//! A player whose login has read their file but who still waits for the chunks around them, in one
//! region, while a mod in another region reaches for what they own (`native_inventories.rs`,
//! `native_offline_player_data.rs`): their next save writes over the file, so a change of it then
//! would be lost or overwrite what the login loaded.
use super::{
    Game, api_values::TryIntoApi, native_entity_refs::tests::load_join_area,
    native_guest_turn_tests::with_guests, native_inventories::with_offline_inventory_locks,
    native_player_death::tests::new_guest,
};
use horizon_client::{items::ItemStack, lan::playerdata, save::read_dat};
use horizon_core::nbt::Tag;
use mod_api::{
    OfflinePlayerDataRefusal, PlayerInventoryError as Error, PlayerInventoryKind,
    PlayerInventoryMove,
};

const KIND: PlayerInventoryKind = PlayerInventoryKind::Player;
const AT: [f64; 3] = [3.0, 64.0, 5.0];
/// Who waits, in the first region, with apples in their file; and who is played in the second,
/// with bread.
const WAITING: u128 = 12;
const PLAYING: u128 = 13;
const APPLES: u32 = 5;
const BREAD: u32 = 2;

fn apples() -> ItemStack {
    ItemStack::new("minecraft:apple", APPLES)
}

fn bread() -> ItemStack {
    ItemStack::new("minecraft:bread", BREAD)
}

fn api(stack: ItemStack) -> mod_api::ItemStack {
    stack.try_into_api().unwrap()
}

/// Two regions of one server: the first one's login of [`WAITING`] waits, the second holds
/// [`PLAYING`].
fn with_a_waiting_login(test: impl FnOnce(&mut Game<'_>, &mut Game<'_>) + Send + 'static) {
    super::region_teleport_tests::on_server_stack(move || {
        with_guests(|a| {
            let dir = tempfile::tempdir().unwrap();
            a.world_root = dir.path().to_owned();
            playerdata::directory(dir.path());
            let mut b = super::regions::tests::spare_game(a);
            b.copy_world_settings_from(a);
            b.world_root = a.world_root.clone();
            b.lan = Some(a.lan.as_ref().unwrap().region_shell());
            b.regions.worker = false;
            let dim = a.dim;
            let kit = a.take_player_kit(13, dim).unwrap();
            b.give_player_kit(kit, dim);
            b.bind_lan_residents();
            let hub = &mut b.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.inventory[0] = Some(bread()));
            let playing = b.server_player_inventory(PLAYING, KIND).unwrap();
            assert!(playing.online, "a mod there reaches them");

            // They left with the apples, and log in again.
            let hub = &mut a.lan.as_mut().unwrap().hub;
            let mut left = hub.guests.remove(hub.guests.connection_index(12).unwrap());
            (left.position, left.dimension) = (AT, dim.id().into());
            left.inventory[0] = Some(apples());
            assert!(playerdata::save(&left, dir.path()));
            let shared = hub.lan.shared.clone();
            shared.roster_remove(12);
            let address = "127.0.0.1:1".parse().unwrap();
            assert_eq!(shared.try_admit(address, WAITING, "guest"), None);
            let mut back = new_guest(14, WAITING);
            back.placed = false;
            hub.guests.push(back);
            hub.publish_roster();
            a.world.chunks.clear();
            a.lan_guest_joined(14, &[], AT);
            let guest = a.lan.as_ref().unwrap().hub.guest(14).unwrap();
            assert!(!guest.placed, "they wait for their chunks");
            assert_eq!(guest.inventory[0], Some(apples()), "their file is read");
            test(a, &mut b);
        });
    });
}

/// The chunks come, they join, seen from `b`, and leave again, saved.
fn join_and_leave(a: &mut Game<'_>, b: &mut Game<'_>) {
    load_join_area(a);
    a.resume_pending_spawns();
    let hub = &mut a.lan.as_mut().unwrap().hub;
    assert!(hub.guest(14).unwrap().placed, "they joined");
    let seen = b.server_player_inventory(WAITING, KIND);
    assert!(matches!(seen, Err(Error::Elsewhere)));
    assert!(a.server_player_inventory(WAITING, KIND).unwrap().online);
    let hub = &mut a.lan.as_mut().unwrap().hub;
    let index = hub.guests.connection_index(14).unwrap();
    let mut guest = hub.guests.remove(index);
    let shared = hub.lan.shared.clone();
    a.save_guest(&mut guest);
    shared.roster_remove(14);
    shared.release(WAITING);
}

/// How many of `item` the two players own between them, one away and one in `b`.
fn owned(a: &mut Game<'_>, b: &mut Game<'_>, item: &str) -> u32 {
    let away = a.server_player_inventory(WAITING, KIND).unwrap();
    assert!(!away.online);
    let here = b.server_player_inventory(PLAYING, KIND).unwrap();
    assert!(here.online);
    let stacks = away.slots.iter().chain(&here.slots).flatten();
    stacks
        .filter(|stack| stack.item().id(b) == item)
        .map(|stack| stack.count())
        .sum()
}

#[test]
#[ignore = "daily"]
fn a_stack_taken_from_a_player_who_waits_to_join_stays_theirs() {
    with_a_waiting_login(|a, b| {
        let request = PlayerInventoryMove::new((WAITING, KIND, 0), api(apples()), (PLAYING, KIND));
        let read = b.server_player_inventory(WAITING, KIND);
        let taken = b.server_move_inventory_stack(&request);
        join_and_leave(a, b);
        assert_eq!(owned(a, b, "minecraft:apple"), APPLES);
        assert_eq!(taken, Err(Error::LoggingIn));
        assert!(matches!(read, Err(Error::LoggingIn)));
        // Away for good, they can be reached again.
        b.server_move_inventory_stack(&request).unwrap();
        assert_eq!(owned(a, b, "minecraft:apple"), APPLES);
    });
}

#[test]
#[ignore = "daily"]
fn a_stack_given_to_a_player_who_waits_to_join_is_not_lost() {
    with_a_waiting_login(|a, b| {
        let request = PlayerInventoryMove::new((PLAYING, KIND, 0), api(bread()), (WAITING, KIND));
        let given = b.server_move_inventory_stack(&request);
        join_and_leave(a, b);
        assert_eq!(owned(a, b, "minecraft:bread"), BREAD);
        assert_eq!(given, Err(Error::LoggingIn));
    });
}

/// The two halves of a move between regions: a refused one leaves the stack with whoever had it.
#[test]
#[ignore = "daily"]
fn half_a_move_with_a_player_who_waits_to_join_is_refused() {
    with_a_waiting_login(|a, b| {
        let taken = b.server_take_inventory_stack(WAITING, KIND, 0, &apples());
        let in_hand = if taken.is_ok() { APPLES } else { 0 };
        let sticks = ItemStack::new("minecraft:stick", 3);
        let given = b.server_give_inventory_stack(WAITING, KIND, &sticks);
        let kept = if given.is_ok() { 0 } else { 3 };
        join_and_leave(a, b);
        assert_eq!(owned(a, b, "minecraft:apple") + in_hand, APPLES);
        assert_eq!(owned(a, b, "minecraft:stick") + kept, 3);
        assert_eq!(
            (taken, given),
            (Err(Error::LoggingIn), Err(Error::LoggingIn))
        );
    });
}

/// The whole file written for a player who waits would be gone with their next save.
#[test]
#[ignore = "daily"]
fn the_file_of_a_player_who_waits_to_join_is_not_replaced() {
    with_a_waiting_login(|a, b| {
        let mut data = b.offline_player_data(WAITING).unwrap();
        data.insert("XpLevel".into(), Tag::Int(9));
        let set = b.set_offline_player_data(WAITING, data);
        join_and_leave(a, b);
        // Waits until the save of their leave is in the file.
        a.server_player_inventory(WAITING, KIND).unwrap();
        let file = read_dat(&playerdata::path(&a.world_root, WAITING)).unwrap();
        assert_eq!(set.is_ok(), file.get("XpLevel") == Some(&Tag::Int(9)));
        assert_eq!(set, Err(OfflinePlayerDataRefusal::Online));

        // Nor is that of a player who left and is not saved yet.
        let data = b.offline_player_data(WAITING).unwrap();
        let leaving = (a.lan.as_mut().unwrap().hub).hold_player_logout(WAITING);
        let set = b.set_offline_player_data(WAITING, data.clone());
        assert_eq!(set, Err(OfflinePlayerDataRefusal::Online));
        drop(leaving);
        b.set_offline_player_data(WAITING, data).unwrap();

        // Nor does a player whose first login is under way get a file.
        let shared = a.lan.as_ref().unwrap().hub.lan.shared.clone();
        let address = "127.0.0.1:1".parse().unwrap();
        assert_eq!(shared.try_admit(address, 77, "new"), None);
        let made = b.create_offline_player_data(77, "new");
        assert_eq!(made, Err(OfflinePlayerDataRefusal::Online));
        assert!(!playerdata::path(&a.world_root, 77).exists());
    });
}

/// Their connection ends while they wait, and this region places them before it hears of that: what it read from their
/// file is saved.
#[test]
#[ignore = "daily"]
fn the_file_of_a_player_whose_connection_ends_as_they_wait_is_not_changed() {
    with_a_waiting_login(|a, b| {
        a.lan.as_ref().unwrap().hub.lan.shared.release(WAITING);
        let taken = b.server_take_inventory_stack(WAITING, KIND, 0, &apples());
        let data = b.offline_player_data(WAITING).unwrap();
        let set = b.set_offline_player_data(WAITING, data);
        join_and_leave(a, b);
        assert_eq!(taken, Err(Error::LoggingIn));
        assert_eq!(set, Err(OfflinePlayerDataRefusal::Online));
    });
}

/// The region whose mod changes the file has hung and was let go: its own players are not saved any more, so neither
/// is the change.
#[test]
#[ignore = "daily"]
fn a_region_that_was_let_go_changes_no_players_file() {
    with_a_waiting_login(|a, b| {
        join_and_leave(a, b);
        a.server_player_inventory(WAITING, KIND).unwrap();
        let file = playerdata::path(&a.world_root, WAITING);
        let old = std::fs::read(&file).unwrap();
        let data = b.offline_player_data(WAITING).unwrap();
        b.regions.abandoned = Some(std::sync::Arc::new(true.into()));
        let request = PlayerInventoryMove::new((WAITING, KIND, 0), api(apples()), (PLAYING, KIND));
        assert!(b.server_move_inventory_stack(&request).is_err());
        assert!((b.server_take_inventory_stack(WAITING, KIND, 0, &apples())).is_err());
        let refused = Err(OfflinePlayerDataRefusal::Online);
        assert_eq!(b.set_offline_player_data(WAITING, data), refused);
        assert_eq!(b.create_offline_player_data(77, "new"), refused);
        assert!(std::fs::read(&file).unwrap() == old);
    });
}

/// A login that starts while the whole file is being replaced keeps the file it is about to read.
#[test]
#[ignore = "daily"]
fn a_login_during_a_whole_file_write_keeps_the_old_file() {
    with_a_waiting_login(|a, b| {
        join_and_leave(a, b);
        let shared = a.lan.as_ref().unwrap().hub.lan.shared.clone();
        let world = a.world_root.clone();
        let file = playerdata::path(&world, WAITING);
        let old = std::fs::read(&file).unwrap();
        let data = b.offline_player_data(WAITING).unwrap();
        let (busy, is_busy) = std::sync::mpsc::channel();
        let set = std::thread::scope(|scope| {
            let (login, world) = (&shared, &world);
            scope.spawn(move || {
                with_offline_inventory_locks(world, &[WAITING], || {
                    busy.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    let address = "127.0.0.1:1".parse().unwrap();
                    assert_eq!(login.try_admit(address, WAITING, "guest"), None);
                });
            });
            is_busy.recv().unwrap();
            b.set_offline_player_data(WAITING, data)
        });
        assert_eq!(set, Err(OfflinePlayerDataRefusal::Online));
        assert!(std::fs::read(&file).unwrap() == old, "the file they read");
    });
}
