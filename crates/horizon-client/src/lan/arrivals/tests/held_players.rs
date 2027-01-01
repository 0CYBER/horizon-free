// ---- the held player's limits and its picture of the others ------------

/// A held player held under the hub's own settings.
fn held_with_a_watcher(settings: super::Settings) -> (Hub, Receiver<Out>, Receiver<Out>) {
    let mut hub = hub();
    hub.transfers = Some(super::Transfers::new(settings));
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    hub.publish_roster();
    table(&hub)
        .expect(2, Duration::from_secs(10), Instant::now())
        .unwrap();
    let (newcomer, mine) = guest(2, 2, "Newcomer");
    hub.guests.push(newcomer);
    login_starts(&mut hub, 2);
    place(&mut hub, 2);
    assert!(hub.guests[1].held);
    let _ = (ids(&seen), ids(&mine));
    (hub, seen, mine)
}

/// `[transfer]`'s `max_hold_seconds` sets the wait, and a held player whose
/// connection is slow to close is kicked and reported once, not on every tick.
#[test]
fn a_held_player_waits_the_servers_time_and_is_dropped_once() {
    let settings = super::Settings {
        max_hold_ticks: 40,
        ..super::Settings::default()
    };
    let (mut hub, _seen, _mine) = held_with_a_watcher(settings);
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    hub.ticks = hub.guests[1].held_since + 38;
    assert!(!hub.poll(&mut ctx).iter().any(|e| is_warn(e, "dropped")));
    assert!(hub.poll(&mut ctx).iter().any(|e| is_warn(e, "dropped")));
    // The guest stays until its connection closes: no second kick.
    assert_eq!(hub.guests.len(), 2);
    for _ in 0..5 {
        assert!(!hub.poll(&mut ctx).iter().any(|e| is_warn(e, "dropped")));
    }
}

/// A player who joins while another is held is in the held one's list, or
/// the held client drops its entity; and one who leaves goes from that list.
#[test]
fn a_held_player_hears_of_the_players_who_join_and_leave() {
    let (mut hub, seen, mine) = held_with_a_watcher(super::Settings::default());
    let (late, _late_rx) = guest(3, 3, "Late");
    hub.guests.push(late);
    place(&mut hub, 3);
    let told = ids(&mine);
    assert!(told.contains(&id::PLAYER_INFO_UPDATE), "{told:?}");
    assert!(
        !told.contains(&id::SYSTEM_CHAT),
        "the held player is not in the chat yet: {told:?}"
    );
    let _ = ids(&seen);
    let i = hub.guests.iter().position(|g| g.uuid == 1).unwrap();
    hub.remove_guest(i, "Disconnected");
    let told = ids(&mine);
    assert!(told.contains(&id::PLAYER_INFO_REMOVE), "{told:?}");
    assert!(told.contains(&id::REMOVE_ENTITIES), "{told:?}");
}

#[test]
fn player_drop_is_refused_with_transfers_off() {
    let mut hub = hub();
    hub.transfers = None;
    assert_eq!(super::drop_request(&mut hub, UUID)["error"], super::OFF);
}

// ---- player-import ------------------------------------------------------

/// The record of the exported guest, and a second hub in which the same player is held
/// (with a placed watcher), ready to take it.
fn held_in_a_second_hub() -> (serde_json::Value, Hub, Receiver<Out>, Receiver<Out>) {
    let (mut source, i) = exported_guest();
    let record = super::export_record(&mut source, i, true, Default::default()).unwrap();
    let mut hub = hub();
    let (mut watcher, seen) = guest(1, 1, "Watcher");
    watcher.placed = true;
    hub.guests.push(watcher);
    assert_eq!(
        super::expect_request(&mut hub, UUID, Instant::now())["ok"],
        true
    );
    let (newcomer, mine) = guest(2, UUID_N, "Alex");
    hub.guests.push(newcomer);
    login_starts(&mut hub, UUID_N);
    place(&mut hub, 2);
    let _ = (ids(&seen), ids(&mine));
    (record, hub, seen, mine)
}

/// What the game does with a request (`game/interface/dedicated/transfer.rs`), without the disk: the
/// import, then the placing unless `"place": false`. The catalog has vanilla's bounds of the
/// attributes the record's values are checked against.
fn import_player(
    hub: &mut Hub,
    uuid: u128,
    request: &serde_json::Value,
) -> Result<crate::lan::import::Imported, String> {
    import_player_with(hub, 1024.0, uuid, request)
}

/// [`import_player`] with `max_health` bounded at `max_health`, as a mod
/// that widened it leaves the catalog (arismoko/horizon#3728).
fn import_player_with(
    hub: &mut Hub,
    max_health: f64,
    uuid: u128,
    request: &serde_json::Value,
) -> Result<crate::lan::import::Imported, String> {
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let attributes = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [
            {"id": "minecraft:max_health", "default": bits(20.0), "min": bits(1.0), "max": bits(max_health), "syncable": true},
            {"id": "minecraft:max_absorption", "default": bits(0.0), "min": bits(0.0), "max": bits(2048.0), "syncable": true},
        ],
        "entities": {},
    }))
    .unwrap();
    let done =
        crate::lan::import::import_player(hub, &attributes, &Default::default(), uuid, request)?;
    if done.place {
        hub.confirm_arrival(uuid, done.handover)?;
    }
    Ok(done)
}

/// `player-confirm` as the game runs it, without the disk. A request of the unique id alone
/// is given the held player's hand-over id, as a proxy would.
fn confirm(hub: &mut Hub, args: &str) -> serde_json::Value {
    let mut args = args.to_owned();
    if let [one] = args.split_whitespace().collect::<Vec<_>>().as_slice()
        && let Some(id) = super::parse_uuid(one)
            .and_then(|u| hub.guests.iter().find(|g| g.uuid == u))
            .and_then(|g| g.arrival_handover)
    {
        args = format!("{one} {}", super::handover_text(id));
    }
    match super::confirm_args(hub, &args) {
        Ok((uuid, id)) => match hub.confirm_arrival(uuid, id) {
            Ok(announced) => {
                serde_json::json!({ "ok": true, "placed": true, "announced": announced })
            }
            Err(e) => serde_json::json!({ "error": e }),
        },
        Err(e) => serde_json::json!({ "error": e }),
    }
}

#[test]
fn a_whole_record_makes_the_held_player_the_player_it_was_exported_from() {
    let (record, mut hub, seen, mine) = held_in_a_second_hub();
    let (source, i) = exported_guest();
    let done = import_player(&mut hub, UUID_N, &serde_json::json!({ "record": record })).unwrap();
    assert_eq!(done.parts.len(), crate::lan::import::PARTS.len());
    assert!(done.announce);
    let g = &hub.guests[1];
    assert!(g.placed && !g.held && g.handover.is_none());
    // The whole player: the compound a save would write is the same one.
    assert_eq!(
        crate::lan::playerdata::player_tag(g),
        crate::lan::playerdata::player_tag(&source.guests[i])
    );
    assert_eq!(g.position, [10.5, 70.0, -3.25]);
    assert_eq!((g.xp_level, g.food, g.game_mode, g.selected), (7, 12, 1, 3));
    // The player already there is told it has come, as for a login.
    let told = ids(&seen);
    assert!(told.contains(&id::SYSTEM_CHAT), "{told:?}");
    assert!(told.contains(&id::PLAYER_INFO_UPDATE), "{told:?}");
    // And the player is told what the import changed.
    let sent = ids(&mine);
    for wanted in [
        id::GAME_EVENT,
        id::PLAYER_ABILITIES,
        id::SET_HELD_SLOT,
        id::PLAYER_POSITION,
    ] {
        assert!(
            sent.contains(&wanted),
            "packet {wanted} missing from {sent:?}"
        );
    }
}

#[test]
fn a_part_that_is_not_asked_for_keeps_what_the_held_player_has() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    let before = (
        hub.guests[1].position,
        hub.guests[1].health,
        hub.guests[1].xp_level,
        hub.guests[1].game_mode,
    );
    let request = serde_json::json!({ "record": record, "parts": ["inventory", "ender_chest"] });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert_eq!(done.parts, vec!["inventory", "ender_chest"]);
    let g = &hub.guests[1];
    // Only the inventory came; the position, health, experience and mode are the held player's own.
    assert_eq!((g.position, g.health, g.xp_level, g.game_mode), before);
    assert!(
        g.inventory[0].is_some(),
        "the stone came with the inventory"
    );
    assert_eq!(g.selected, 3);
    assert!(
        g.placed && !g.held,
        "a partial import still lets the player in"
    );
}

#[test]
fn the_parts_come_in_a_fixed_order_whatever_order_they_were_asked_in() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    let request =
        serde_json::json!({ "record": record, "parts": ["position", "inventory", "inventory"] });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert_eq!(done.parts, vec!["inventory", "position"]);
}

#[test]
fn a_silent_import_tells_no_one() {
    let (record, mut hub, seen, _mine) = held_in_a_second_hub();
    let request = serde_json::json!({ "record": record, "announce": false });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert!(!done.announce);
    assert!(hub.guests[1].placed);
    // No join line, but the list entry: the watcher will be sent the player's entity, and a
    // client adds a player's entity only with its list entry.
    let told = ids(&seen);
    assert!(!told.contains(&id::SYSTEM_CHAT), "{told:?}");
    assert!(told.contains(&id::PLAYER_INFO_UPDATE), "{told:?}");
}

/// Every refusal leaves the held player exactly as it was, and tells the world nothing.
#[test]
fn a_record_that_cannot_be_taken_changes_nothing() {
    let (record, mut hub, seen, mine) = held_in_a_second_hub();
    let mut cases: Vec<(&str, serde_json::Value)> = Vec::new();
    let with = |key: &str, value: serde_json::Value| {
        let mut r = record.clone();
        r[key] = value;
        serde_json::json!({ "record": r })
    };
    cases.push(("version", with("version", serde_json::json!(2))));
    cases.push(("no version", with("version", serde_json::Value::Null)));
    cases.push(("data version", with("data_version", serde_json::json!(1))));
    cases.push((
        "another player",
        with(
            "uuid",
            serde_json::json!("00000000-0000-0000-0000-000000000001"),
        ),
    ));
    cases.push(("not base64", with("player", serde_json::json!("%%%"))));
    cases.push(("not NBT", with("player", serde_json::json!("AAAA"))));
    cases.push(("no record", serde_json::json!({})));
    cases.push((
        "unknown part",
        serde_json::json!({ "record": record, "parts": ["luck"] }),
    ));
    cases.push((
        "parts not a list",
        serde_json::json!({ "record": record, "parts": "all" }),
    ));
    cases.push((
        "announce not a bool",
        serde_json::json!({ "record": record, "announce": "yes" }),
    ));
    let before = crate::lan::playerdata::player_tag(&hub.guests[1]);
    for (what, request) in &cases {
        let error = import_player(&mut hub, UUID_N, request).expect_err(what);
        assert!(!error.is_empty(), "{what}");
        let g = &hub.guests[1];
        assert!(g.held && !g.placed, "{what}: the player must still be held");
        assert_eq!(
            crate::lan::playerdata::player_tag(g),
            before,
            "{what}: nothing may change"
        );
    }
    assert_eq!(ids(&seen), Vec::<i32>::new());
    assert_eq!(ids(&mine), Vec::<i32>::new());
}

/// A record's level is compared as it is named: a pocket level is not the Overworld.
#[test]
fn a_record_from_a_mod_level_takes_its_position_only_into_that_level() {
    let (mut source, i) = exported_guest();
    source
        .guests
        .update(i, |g| g.dimension = "test:pocket".into());
    let record = super::export_record(&mut source, i, true, Default::default()).unwrap();
    let (_, mut hub, _seen, _mine) = held_in_a_second_hub();
    let request = serde_json::json!({ "record": record, "parts": ["position"] });
    // The held player is in the Overworld.
    let error = import_player(&mut hub, UUID_N, &request).unwrap_err();
    assert!(error.contains("position cannot be taken"), "{error}");
    assert!(hub.guests[1].held);
    // Held in the pocket itself, it takes the position.
    hub.guests.update(1, |g| g.dimension = "test:pocket".into());
    import_player(&mut hub, UUID_N, &request).unwrap();
    assert_eq!(hub.guests[1].position, [10.5, 70.0, -3.25]);
    assert_eq!(hub.guests[1].dimension, "test:pocket");
}

#[test]
fn a_position_in_another_dimension_is_refused_but_the_other_parts_can_come() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    // Make the held player's world the Nether: the record is in the Overworld.
    {
        let value = "minecraft:the_nether".into();
        hub.guests.update(1, |g| g.dimension = value);
    }
    let all = serde_json::json!({ "record": record });
    let error = import_player(&mut hub, UUID_N, &all).unwrap_err();
    assert!(error.contains("position cannot be taken"), "{error}");
    assert!(hub.guests[1].held);
    let without = serde_json::json!({ "record": record, "parts": ["inventory", "experience"] });
    import_player(&mut hub, UUID_N, &without).unwrap();
    assert_eq!(
        hub.guests[1].dimension, "minecraft:the_nether",
        "the client's world did not change"
    );
    assert_eq!(hub.guests[1].xp_level, 7);
}

#[test]
fn only_a_held_player_can_be_imported_into() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    let request = serde_json::json!({ "record": record });
    // A placed player is not a target.
    {
        let value = false;
        hub.guests.update(1, |g| g.held = value);
    }
    {
        let value = true;
        hub.guests.update(1, |g| g.placed = value);
    }
    let error = import_player(&mut hub, UUID_N, &request).unwrap_err();
    assert!(
        error.contains("no player with that unique id is held"),
        "{error}"
    );
    // Nor a player nobody holds.
    let mut empty = self::hub();
    let error = import_player(&mut empty, UUID_N, &request).unwrap_err();
    assert!(
        error.contains("no player with that unique id is held"),
        "{error}"
    );
}

// ---- player-import without placing, player-confirm, and the cancel ------

fn import_without_placing(request_extra: serde_json::Value) -> (Hub, Receiver<Out>, Receiver<Out>) {
    let (record, mut hub, seen, mine) = held_in_a_second_hub();
    let mut request = serde_json::json!({ "record": record, "place": false });
    for (k, v) in request_extra.as_object().unwrap() {
        request[k] = v.clone();
    }
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert!(!done.place);
    (hub, seen, mine)
}

/// The import changes the player and tells its client, but the world still does not know it.
#[test]
fn an_import_that_does_not_place_leaves_the_player_held_and_tells_only_its_client() {
    let (hub, seen, mine) = import_without_placing(serde_json::json!({}));
    let g = &hub.guests[1];
    assert!(g.held && !g.placed && g.imported && g.arrival_announce);
    assert_eq!(
        (g.xp_level, g.food, g.game_mode, g.position),
        (7, 12, 1, [10.5, 70.0, -3.25])
    );
    assert_eq!(
        ids(&seen),
        Vec::<i32>::new(),
        "the watcher must hear nothing"
    );
    let sent = ids(&mine);
    for wanted in [
        id::GAME_EVENT,
        id::PLAYER_ABILITIES,
        id::SET_HELD_SLOT,
        id::PLAYER_POSITION,
    ] {
        assert!(
            sent.contains(&wanted),
            "packet {wanted} missing from {sent:?}"
        );
    }
}

#[test]
fn confirming_places_the_player_and_announces_it_as_the_import_asked() {
    let (mut hub, seen, mine) = import_without_placing(serde_json::json!({}));
    let _ = ids(&mine);
    let reply = confirm(&mut hub, UUID);
    assert_eq!(
        reply,
        serde_json::json!({"ok": true, "placed": true, "announced": true})
    );
    let g = &hub.guests[1];
    assert!(g.placed && !g.held && !g.imported);
    let told = ids(&seen);
    assert!(
        told.contains(&id::SYSTEM_CHAT) && told.contains(&id::PLAYER_INFO_UPDATE),
        "{told:?}"
    );
    // What the client did since the import was not acted on: it is put back where the
    // server has it, the position to confirm again and the inventory.
    let sent = ids(&mine);
    assert!(sent.contains(&id::PLAYER_POSITION), "{sent:?}");
    assert!(sent.contains(&id::CONTAINER_SET_CONTENT), "{sent:?}");
}

/// The arrival's join line names the player as the server's own join line does: by its
/// nickname and team (Player.getDisplayName), not only by its account name.
#[test]
fn the_join_line_of_an_arrival_shows_its_nickname() {
    let (mut hub, seen, _mine) = import_without_placing(serde_json::json!({}));
    hub.set_nickname(UUID_N, Some("Captain".into()));
    let _ = packets(&seen);
    let reply = confirm(&mut hub, UUID);
    assert_eq!(reply["placed"], true);
    let lines: Vec<Vec<u8>> = packets(&seen)
        .into_iter()
        .filter(|(id, _)| *id == id::SYSTEM_CHAT)
        .map(|(_, body)| body)
        .collect();
    assert_eq!(lines.len(), 1, "one join line");
    assert!(
        lines[0].windows(b"Captain".len()).any(|w| w == b"Captain"),
        "the join line names the nickname"
    );
}

#[test]
fn a_silent_import_stays_silent_when_it_is_confirmed() {
    let (mut hub, seen, _mine) = import_without_placing(serde_json::json!({ "announce": false }));
    let reply = confirm(&mut hub, UUID);
    assert_eq!(
        reply,
        serde_json::json!({"ok": true, "placed": true, "announced": false})
    );
    assert!(hub.guests[1].placed);
    let told = ids(&seen);
    assert!(!told.contains(&id::SYSTEM_CHAT), "{told:?}");
    assert!(told.contains(&id::PLAYER_INFO_UPDATE), "{told:?}");
}

/// The cancel: a failure after the import, before anything reached the client, removes the
/// player from this server with no file and no word to anyone.
#[test]
fn dropping_an_imported_but_unconfirmed_player_cancels_the_arrival_without_a_word() {
    let (mut hub, seen, mine) = import_without_placing(serde_json::json!({}));
    let _ = ids(&mine);
    let reply = super::drop_request(&mut hub, UUID);
    assert_eq!(
        (reply["held"].as_bool(), reply["expected"].as_bool()),
        (Some(true), Some(false))
    );
    assert!(matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
    let gone = hub.remove_guest(1, "dropped");
    assert!(
        gone.held && !gone.placed && !gone.released,
        "never placed: the game saves nothing"
    );
    assert_eq!(
        ids(&seen),
        Vec::<i32>::new(),
        "the watcher must hear nothing"
    );
    // And it cannot be confirmed any more.
    let reply = confirm(&mut hub, UUID);
    assert!(reply["error"].is_string(), "{reply}");
}

#[test]
fn a_confirmation_is_refused_for_a_player_that_is_not_imported_and_changes_nothing() {
    let (_record, mut hub, seen, _mine) = held_in_a_second_hub();
    for args in ["", "nonsense", &format!("{UUID} now")] {
        assert!(confirm(&mut hub, args)["error"].is_string(), "{args:?}");
    }
    // Held, but nothing was imported.
    let reply = confirm(&mut hub, &format!("{UUID} {}", "0".repeat(32)));
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("not been imported"),
        "{reply}"
    );
    assert!(hub.guests[1].held && !hub.guests[1].placed);
    // Not held at all.
    let reply = confirm(
        &mut hub,
        &format!("00000000000000000000000000000009 {}", "0".repeat(32)),
    );
    assert!(
        reply["error"].as_str().unwrap().contains("no player"),
        "{reply}"
    );
    assert_eq!(ids(&seen), Vec::<i32>::new());
}

#[test]
fn place_is_true_or_false() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    let request = serde_json::json!({ "record": record, "place": "later" });
    assert!(import_player(&mut hub, UUID_N, &request).is_err());
    assert!(hub.guests[1].held && !hub.guests[1].imported);
}

/// A proxy that dies between the import and the confirmation leaves nothing behind.
#[test]
fn an_imported_player_nobody_confirms_is_dropped_like_any_held_player() {
    let (mut hub, seen, mine) = import_without_placing(serde_json::json!({}));
    let _ = ids(&mine);
    let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = tick_context(&mut world, &border, &mut next);
    hub.ticks = hub.guests[1].held_since + super::Settings::default().max_hold_ticks - 1;
    let events = hub.poll(&mut ctx);
    assert!(events.iter().any(|e| is_warn(e, "dropped")));
    assert!(matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
    assert_eq!(ids(&seen), Vec::<i32>::new());
}

// ---- an import replaces the inventory, it does not mix with the target's own ----

/// A player who has played on the target before has its own inventory in the file the
/// target loaded when it logged in. The imported inventory must REPLACE it: a slot the
/// record leaves empty is empty afterwards, not the target's old item.
#[test]
fn an_imported_inventory_replaces_the_one_the_target_loaded_for_the_player() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    // What the target's file gave the held player: items in slots the record leaves empty,
    // in the armour and the off hand, and an ender chest item.
    {
        hub.guests.update(1, |g| {
            g.inventory[5] = Some(ItemStack::new("minecraft:dirt", 3));
            g.inventory[20] = Some(ItemStack::new("minecraft:cobblestone", 9));
            g.armor[0] = Some(ItemStack::new("minecraft:iron_boots", 1));
            g.offhand = Some(ItemStack::new("minecraft:shield", 1));
            g.equipment.set(
                horizon_items::equipment::BODY,
                Some(ItemStack::new("minecraft:diamond", 1)),
            );
            g.ender_items[0] = Some(ItemStack::new("minecraft:diamond", 2));
        });
    }
    import_player(
        &mut hub,
        UUID_N,
        &serde_json::json!({ "record": record, "place": false }),
    )
    .unwrap();
    let g = &hub.guests[1];
    // The exported player had only the stone in slot 0.
    assert_eq!(
        g.inventory[0].as_ref().map(|s| (&*s.item, s.count)),
        Some(("minecraft:stone", 5))
    );
    for slot in 1..36 {
        assert!(
            g.inventory[slot].is_none(),
            "slot {slot} still holds the target's old item"
        );
    }
    assert!(g.armor.iter().all(Option::is_none), "the old armour stayed");
    assert!(g.offhand.is_none(), "the old off hand item stayed");
    assert!(g.equipment.is_empty(), "the old body or saddle item stayed");
    assert!(
        g.ender_items.iter().all(Option::is_none),
        "the old ender chest stayed"
    );
    // And what the client is told is that inventory: the window content has no dirt.
    let items = (0..46).filter(|&s| g.menu_slot(s).is_some()).count();
    assert_eq!(items, 1, "the inventory menu holds the stone only");
}

/// Parts that are not imported keep the target's own, items included.
#[test]
fn an_inventory_that_is_not_imported_keeps_the_targets_items() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    hub.guests.update(1, |g| {
        g.inventory[5] = Some(ItemStack::new("minecraft:dirt", 3));
    });
    let request = serde_json::json!({ "record": record, "parts": ["experience"], "place": false });
    import_player(&mut hub, UUID_N, &request).unwrap();
    assert!(
        hub.guests[1].inventory[5].is_some(),
        "the target's dirt must stay"
    );
    assert!(
        hub.guests[1].inventory[0].is_none(),
        "the record's stone must not come"
    );
}

#[test]
fn the_game_mode_part_keeps_or_imports_the_whole_abilities_state() {
    let (mut source, i) = exported_guest();
    source.guests.update(i, |g| {
        g.game_mode = 1;
        g.previous_game_mode = Some(2);
        g.abilities.update_for_mode(1);
        g.abilities.flying = true;
        g.abilities.flying_speed = 0.2;
        g.abilities.walking_speed = 0.3;
    });
    let record = super::export_record(&mut source, i, true, Default::default()).unwrap();
    let (_, mut hub, _seen, _mine) = held_in_a_second_hub();
    let kept = hub.guests.update(1, |g| {
        g.game_mode = 3;
        g.previous_game_mode = Some(0);
        g.abilities.update_for_mode(3);
        g.abilities.flying_speed = 0.4;
        g.abilities.walking_speed = 0.5;
        g.abilities
    });
    import_player(
        &mut hub,
        UUID_N,
        &serde_json::json!({
            "record": record, "parts": ["inventory"], "place": false,
        }),
    )
    .unwrap();
    let g = &hub.guests[1];
    assert_eq!(
        (g.game_mode, g.previous_game_mode, g.abilities),
        (3, Some(0), kept)
    );
    import_player(
        &mut hub,
        UUID_N,
        &serde_json::json!({
            "record": record, "parts": ["game_mode"], "place": false,
        }),
    )
    .unwrap();
    let g = &hub.guests[1];
    assert_eq!((g.game_mode, g.previous_game_mode), (1, Some(2)));
    assert!(g.abilities.flying && g.abilities.instabuild && g.abilities.may_fly);
    assert_eq!(
        (g.abilities.flying_speed, g.abilities.walking_speed),
        (0.2, 0.3)
    );
}

// ---- the review's points on the import ---------------------------------

/// The source's guest with a body (air, fire, freezing, food exhaustion and timer, a fall
/// and a motion), a key Horizon does not model and a vehicle, exported with `freeze`.
fn record_with_a_body() -> serde_json::Value {
    use horizon_core::nbt::Tag;
    let (mut source, i) = exported_guest();
    source.guests.update(i, |g| {
        g.loaded_body = Some(crate::lan::guest::SavedBody {
            fire_ticks: 100,
            air: 40,
            fall_distance: 2.5,
            velocity: [0.25, 0.0, -0.125],
            food_exhaustion: 1.5,
            food_tick_timer: 33,
            hurt_time: 4,
            ticks_frozen: 60,
            tick_count: 0,
            invulnerable: false,
            invulnerable_time: 0,
            no_gravity: false,
            impulse: Default::default(),
            spawn_extra_particles_on_fall: false,
        });
        let mut extra = Tag::Compound(Default::default());
        if let Tag::Compound(map) = &mut extra {
            map.insert("HorizonTest".into(), Tag::Int(7));
        }
        g.death_time = 3;
        g.saved = Some(extra);
        g.waypoint_icon.style =
            horizon_core::identifier::Identifier::parse("example:flag").unwrap();
    });
    super::export_record(&mut source, i, true, Default::default()).unwrap()
}

/// A whole import carries the whole compound: the body's values and the keys Horizon does
/// not model, which the next save writes again.
#[test]
fn a_whole_import_keeps_the_body_and_the_keys_horizon_does_not_model() {
    use crate::save::number;
    let record = record_with_a_body();
    let (_, mut hub, _seen, _mine) = held_in_a_second_hub();
    import_player(&mut hub, UUID_N, &serde_json::json!({ "record": record })).unwrap();
    let g = &hub.guests[1];
    let body = g.loaded_body.unwrap();
    assert_eq!(
        (body.air, body.fire_ticks, body.ticks_frozen),
        (40, 100, 60)
    );
    assert_eq!((body.food_exhaustion, body.food_tick_timer), (1.5, 33));
    assert_eq!(
        (body.fall_distance, body.velocity),
        (2.5, [0.25, 0.0, -0.125])
    );
    let tag = crate::lan::playerdata::player_tag(g);
    assert_eq!(g.waypoint_icon.style.to_string(), "example:flag");
    assert_eq!(number(tag.get("HorizonTest")), Some(7));
    assert_eq!(number(tag.get("Air")), Some(40));
    assert_eq!(number(tag.get("Fire")), Some(100));
}

/// The body's values follow their parts: the fall and motion the position, the air, fire,
/// freezing, hurt and death times and food exhaustion and timer the health. A part left out keeps the held
/// player's own, and its saved vehicle.
#[test]
fn the_body_values_follow_their_parts() {
    let record = record_with_a_body();
    let (_, mut hub, _seen, _mine) = held_in_a_second_hub();
    let mine = crate::lan::guest::SavedBody {
        fire_ticks: -20,
        air: 300,
        fall_distance: 0.0,
        velocity: [0.0; 3],
        food_exhaustion: 0.0,
        food_tick_timer: 0,
        hurt_time: 2,
        ticks_frozen: 0,
        tick_count: 0,
        invulnerable: false,
        invulnerable_time: 0,
        no_gravity: false,
        impulse: Default::default(),
        spawn_extra_particles_on_fall: false,
    };
    {
        let value = Some(mine);
        hub.guests.update(1, |g| g.loaded_body = value);
    }
    {
        let value = Some([1, 2, 3, 4]);
        hub.guests.update(1, |g| {
            g.saved_vehicle = value;
            g.waypoint_icon.style =
                horizon_core::identifier::Identifier::parse("example:mine").unwrap();
        });
    }
    let request = serde_json::json!({ "record": record, "parts": ["recipe_book"], "place": false });
    import_player(&mut hub, UUID_N, &request).unwrap();
    let g = &hub.guests[1];
    assert_eq!((g.loaded_body.unwrap().hurt_time, g.death_time), (2, 0));
    hub.guests.update(1, |g| g.loaded_body = None);
    import_player(&mut hub, UUID_N, &request).unwrap();
    assert_eq!(hub.guests[1].loaded_body.unwrap().hurt_time, 0);
    hub.guests.update(1, |g| g.loaded_body = Some(mine));
    let request = serde_json::json!({ "record": record, "parts": ["health"], "place": false });
    import_player(&mut hub, UUID_N, &request).unwrap();
    assert_eq!(
        hub.guests[1].waypoint_icon.style.to_string(),
        "example:mine"
    );
    let body = hub.guests[1].loaded_body.unwrap();
    assert_eq!(
        (body.air, body.fire_ticks, body.ticks_frozen),
        (40, 100, 60)
    );
    assert_eq!((body.food_exhaustion, body.food_tick_timer), (1.5, 33));
    assert_eq!((body.hurt_time, hub.guests[1].death_time), (4, 3));
    assert_eq!(
        (body.fall_distance, body.velocity),
        (0.0, [0.0; 3]),
        "not the position's"
    );
    assert_eq!(hub.guests[1].saved_vehicle, Some([1, 2, 3, 4]));
}

/// Values no player can have are refused before the held player is touched.
#[test]
fn a_record_with_impossible_values_is_refused() {
    let cases: [(&str, fn(&mut crate::lan::guest::Guest)); 7] = [
        ("dead", |g| g.health = 0.0),
        ("health not a number", |g| g.health = f32::NAN),
        ("out of the world", |g| g.position = [4.0e7, 64.0, 0.0]),
        ("height out of the world", |g| {
            g.position = [0.0, 3.0e7, 0.0]
        }),
        ("rotation not a number", |g| g.yaw = f32::INFINITY),
        ("health past max_health's 1024", |g| g.health = 2000.0),
        ("food exhaustion past 40", |g| {
            g.loaded_body = Some(crate::lan::guest::SavedBody {
                fire_ticks: -20,
                air: 300,
                fall_distance: 0.0,
                velocity: [0.0; 3],
                food_exhaustion: 41.0,
                food_tick_timer: 0,
                hurt_time: 0,
                ticks_frozen: 0,
                tick_count: 0,
                invulnerable: false,
                invulnerable_time: 0,
                no_gravity: false,
                impulse: Default::default(),
                spawn_extra_particles_on_fall: false,
            });
        }),
    ];
    for (what, spoil) in cases {
        let (mut source, i) = exported_guest();
        source.guests.update(i, spoil);
        let record = super::export_record(&mut source, i, true, Default::default()).unwrap();
        let (_, mut hub, seen, _mine) = held_in_a_second_hub();
        let before = crate::lan::playerdata::player_tag(&hub.guests[1]);
        let error = import_player(&mut hub, UUID_N, &serde_json::json!({ "record": record }))
            .expect_err(what);
        assert!(error.starts_with("the record"), "{what}: {error}");
        assert_eq!(
            crate::lan::playerdata::player_tag(&hub.guests[1]),
            before,
            "{what}"
        );
        assert!(hub.guests[1].held && !hub.guests[1].imported, "{what}");
        assert_eq!(ids(&seen), Vec::<i32>::new(), "{what}");
    }
}

/// arismoko/horizon#3728: a player whose health is past vanilla's 1024, as a mod that
/// widened `max_health` lets one be, is imported where that mod widened it
/// too, and refused where it did not.
#[test]
fn a_record_past_vanillas_health_imports_where_the_bounds_are_widened() {
    let (mut source, i) = exported_guest();
    source.guests.update(i, |g| g.health = 5000.0);
    let record = super::export_record(&mut source, i, true, Default::default()).unwrap();
    let request = serde_json::json!({ "record": record });
    let (_, mut hub, _seen, _mine) = held_in_a_second_hub();
    assert!(import_player(&mut hub, UUID_N, &request).is_err());
    let (_, mut hub, _seen, _mine) = held_in_a_second_hub();
    import_player_with(&mut hub, 1e6, UUID_N, &request).unwrap();
    assert_eq!(hub.guests[1].health, 5000.0);
}

/// The record must be a hand-over's, and the held player takes one hand-over's record.
#[test]
fn an_import_names_its_hand_over() {
    let (source_record, mut hub, _seen, _mine) = held_in_a_second_hub();
    // A read (an export without freeze) is not a hand-over.
    let (mut source, i) = exported_guest();
    let read = super::export_record(&mut source, i, false, Default::default()).unwrap();
    let error =
        import_player(&mut hub, UUID_N, &serde_json::json!({ "record": read })).unwrap_err();
    assert!(error.contains("no hand-over id"), "{error}");
    let request = serde_json::json!({ "record": source_record, "place": false });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert_eq!(
        source_record["handover"].as_str(),
        Some(super::handover_text(done.handover).as_str())
    );
    assert_eq!(hub.guests[1].arrival_handover, Some(done.handover));
    // The same record again is taken (a retry); another hand-over's is not.
    import_player(&mut hub, UUID_N, &request).unwrap();
    let mut other = source_record.clone();
    other["handover"] = serde_json::json!("0".repeat(32));
    let error = import_player(
        &mut hub,
        UUID_N,
        &serde_json::json!({ "record": other, "place": false }),
    )
    .unwrap_err();
    assert!(error.contains("another hand-over"), "{error}");
    // A confirmation of another hand-over is refused, and changes nothing.
    let wrong = confirm(&mut hub, &format!("{UUID} {}", "0".repeat(32)));
    assert!(
        wrong["error"]
            .as_str()
            .unwrap()
            .contains("another hand-over"),
        "{wrong}"
    );
    assert!(hub.guests[1].held && hub.guests[1].imported);
}

/// `player-drop` takes the hand-over id, which must be the imported one; without it the
/// drop goes by the unique id alone.
#[test]
fn a_drop_that_names_a_hand_over_must_name_the_imported_one() {
    let (mut hub, _seen, mine) = import_without_placing(serde_json::json!({}));
    let id = super::handover_text(hub.guests[1].arrival_handover.unwrap());
    let _ = ids(&mine);
    let reply = super::drop_request(&mut hub, &format!("{UUID} {}", "0".repeat(32)));
    assert!(reply["error"].is_string(), "{reply}");
    assert!(mine.try_recv().is_err(), "nothing was dropped");
    for bad in [format!("{UUID} soon"), format!("{UUID} {id} now")] {
        assert!(
            super::drop_request(&mut hub, &bad)["error"].is_string(),
            "{bad}"
        );
    }
    let reply = super::drop_request(&mut hub, &format!("{UUID} {id}"));
    assert_eq!(reply["held"], true, "{reply}");
    assert!(matches!(mine.try_recv(), Ok(Out::Disconnect(_))));
    // While its connection closes, neither a confirmation nor an import takes it.
    let confirmed = confirm(&mut hub, &format!("{UUID} {id}"));
    assert!(confirmed["error"].is_string(), "{confirmed}");
    assert!(!hub.guests[1].placed);
}

/// An arrival kicked or dropped, whose connection has not closed yet, is not placed.
#[test]
fn a_leaving_arrival_cannot_be_imported_or_confirmed() {
    let (record, mut hub, _seen, _mine) = held_in_a_second_hub();
    {
        let value = "Timed out".into();
        hub.guests.update(1, |g| g.left_reason = value);
    }
    let error =
        import_player(&mut hub, UUID_N, &serde_json::json!({ "record": record })).unwrap_err();
    assert!(error.contains("leaving"), "{error}");
    let (mut hub, _seen, _mine) = import_without_placing(serde_json::json!({}));
    let id = super::handover_text(hub.guests[1].arrival_handover.unwrap());
    {
        let value = "Timed out".into();
        hub.guests.update(1, |g| g.left_reason = value);
    }
    let reply = confirm(&mut hub, &format!("{UUID} {id}"));
    assert!(
        reply["error"].as_str().unwrap().contains("leaving"),
        "{reply}"
    );
    assert!(!hub.guests[1].placed);
}

/// The login sent the target's recipe book; the import sends the imported one.
#[test]
fn an_import_sends_the_recipe_book_again() {
    let (_hub, _seen, mine) = import_without_placing(serde_json::json!({}));
    let sent = ids(&mine);
    assert!(sent.contains(&id::RECIPE_BOOK_SETTINGS), "{sent:?}");
}

/// After the commit, a retry of the confirm (or of the import) whose reply was lost finds the
/// player placed from that same hand-over, and the game answers it the same; another
/// hand-over's id is still refused.
#[test]
fn a_retry_after_the_commit_finds_the_player_placed_from_that_hand_over() {
    let (mut hub, _seen, _mine) = import_without_placing(serde_json::json!({}));
    let id = hub.guests[1].arrival_handover.unwrap();
    let args = format!("{UUID} {}", super::handover_text(id));
    assert_eq!(confirm(&mut hub, &args)["placed"], true);
    assert_eq!(hub.placed_arrival(UUID_N, id), Some(1));
    assert_eq!(super::confirm_args(&hub, &args), Ok((UUID_N, id)));
    assert_eq!(hub.placed_arrival(UUID_N, id ^ 1), None);
    let other = format!("{UUID} {}", super::handover_text(id ^ 1));
    assert!(super::confirm_args(&hub, &other).is_err());
}

// ---- the view follows the imported position ----------------------------

fn held_with_a_record_at(
    at: [f64; 3],
    center: Option<(i32, i32)>,
) -> (serde_json::Value, Hub, Receiver<Out>) {
    held_with_a_record_of(|g| g.position = at, center)
}

fn held_with_a_record_of(
    source_player: impl FnOnce(&mut Guest),
    center: Option<(i32, i32)>,
) -> (serde_json::Value, Hub, Receiver<Out>) {
    let (mut source, i) = exported_guest();
    source.guests.update(i, source_player);
    let record = super::export_record(&mut source, i, true, Default::default()).unwrap();
    let mut hub = hub();
    assert_eq!(
        super::expect_request(&mut hub, UUID, Instant::now())["ok"],
        true
    );
    let (newcomer, mine) = guest(2, UUID_N, "Alex");
    hub.guests.push(newcomer);
    login_starts(&mut hub, UUID_N);
    place(&mut hub, 2);
    {
        let value = center;
        hub.guests.update(0, |g| g.center = value);
    }
    let _ = ids(&mine);
    (record, hub, mine)
}

#[test]
fn an_import_to_another_chunk_moves_the_view_at_once_and_says_so() {
    // Chunk (0, 0) before, chunk (6, -1) after: x 100.5 is block 100, chunk 6; z -3.25 is chunk -1.
    let (record, mut hub, mine) = held_with_a_record_at([100.5, 70.0, -3.25], Some((0, 0)));
    let request = serde_json::json!({ "record": record, "place": false });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert!(done.recentered);
    assert_eq!(
        hub.guests[0].center,
        Some((6, -1)),
        "the view is centred on the new chunk"
    );
    let sent = packets(&mine);
    let centre = sent
        .iter()
        .position(|(i, _)| *i == id::SET_CHUNK_CACHE_CENTER)
        .expect("the new chunk centre is sent with the import");
    let position = sent
        .iter()
        .position(|(i, _)| *i == id::PLAYER_POSITION)
        .unwrap();
    assert!(
        centre < position,
        "the centre goes before the position the client confirms"
    );
    // The centre is the vanilla pair of VarInts: chunk x then chunk z (6, then -1 as an unsigned VarInt).
    let mut r = horizon_protocol::buf::Reader::new(&sent[centre].1);
    assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (6, -1));
}

#[test]
fn an_import_inside_the_same_chunk_does_not_recentre() {
    let (record, mut hub, mine) = held_with_a_record_at([3.5, 64.0, 3.5], Some((0, 0)));
    let request = serde_json::json!({ "record": record, "place": false });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert!(!done.recentered);
    assert_eq!(hub.guests[0].center, Some((0, 0)));
    assert!(!ids(&mine).contains(&id::SET_CHUNK_CACHE_CENTER));
}

#[test]
fn without_the_position_part_the_view_stays_where_it_is() {
    let (record, mut hub, mine) = held_with_a_record_at([100.5, 70.0, -3.25], Some((0, 0)));
    let request = serde_json::json!({ "record": record, "place": false, "parts": ["inventory"] });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    assert!(!done.recentered);
    assert_eq!(hub.guests[0].center, Some((0, 0)));
    assert!(!ids(&mine).contains(&id::SET_CHUNK_CACHE_CENTER));
}

/// A held player that has not been sent any chunk has no view to move: the first tick builds it
/// around the new place.
#[test]
fn a_view_not_yet_built_is_not_recentred() {
    let (record, mut hub, _mine) = held_with_a_record_at([100.5, 70.0, -3.25], None);
    let request = serde_json::json!({ "record": record, "place": false });
    assert!(
        !import_player(&mut hub, UUID_N, &request)
            .unwrap()
            .recentered
    );
}

/// A retried import of the same hand-over (its reply was lost) finds the view already moved,
/// and still says the chunks around the new place are on their way.
#[test]
fn a_retried_import_still_reports_the_recentring() {
    let (record, mut hub, _mine) = held_with_a_record_at([100.5, 70.0, -3.25], Some((0, 0)));
    let request = serde_json::json!({ "record": record, "place": false });
    for _ in 0..2 {
        let done = import_player(&mut hub, UUID_N, &request).unwrap();
        assert!(done.recentered);
    }
}

/// A record whose vehicle is still to be restored puts the player back on it at the vehicle's
/// own place, so a position the request names would be undone: it is refused, and the record's
/// own place is still taken.
#[test]
fn a_named_position_is_refused_for_a_record_with_a_vehicle_to_restore() {
    let (record, mut hub, _mine) = held_with_a_record_of(
        |g| {
            g.position = [10.5, 70.0, -3.25];
            g.saved_vehicle = Some([1, 2, 3, 4]);
        },
        Some((0, 0)),
    );
    let named = serde_json::json!({
        "record": record.clone(), "place": false, "position": [300.5, 64.0, 300.5],
    });
    let error = import_player(&mut hub, UUID_N, &named).unwrap_err();
    assert!(error.contains("vehicle"), "{error}");
    assert!(!hub.guests[0].imported);
    let plain = serde_json::json!({ "record": record, "place": false });
    import_player(&mut hub, UUID_N, &plain).unwrap();
    assert_eq!(hub.guests[0].position, [10.5, 70.0, -3.25]);
    assert_eq!(hub.guests[0].saved_vehicle, Some([1, 2, 3, 4]));
}

#[test]
fn placing_at_once_reports_the_recentring_too() {
    let (record, mut hub, mine) = held_with_a_record_at([100.5, 70.0, -3.25], Some((0, 0)));
    let done = import_player(&mut hub, UUID_N, &serde_json::json!({ "record": record })).unwrap();
    assert!(done.place && done.recentered);
    assert!(ids(&mine).contains(&id::SET_CHUNK_CACHE_CENTER));
}

// ---- where the player arrives: the request's own position, rotation, on-ground -----

/// The position a PlayerPosition packet carries, with its look.
fn position_sent(mine: &Receiver<Out>) -> ([f64; 3], f32, f32) {
    let (id_, payload) = packets(mine)
        .into_iter()
        .rev()
        .find(|(i, _)| *i == id::PLAYER_POSITION)
        .expect("the import sends a position");
    match horizon_protocol::packets::play::Clientbound::decode(id_, &payload).unwrap() {
        horizon_protocol::packets::play::Clientbound::PlayerPosition(p) => {
            (p.position, p.yaw, p.pitch)
        }
        other => panic!("not a position: {other:?}"),
    }
}

#[test]
fn the_requests_position_wins_over_the_records_and_the_client_is_told_it() {
    let (record, mut hub, mine) = held_with_a_record_at([10.5, 70.0, -3.25], Some((0, 0)));
    let request = serde_json::json!({
        "record": record, "place": false,
        "position": [300.5, 64.0, 300.5], "rotation": [90.0, 20.0], "on_ground": false,
    });
    let done = import_player(&mut hub, UUID_N, &request).unwrap();
    let g = &hub.guests[0];
    assert_eq!(g.position, [300.5, 64.0, 300.5]);
    assert_eq!(g.previous_position, [300.5, 64.0, 300.5]);
    assert_eq!((g.yaw, g.pitch, g.head_yaw), (90.0, 20.0, 90.0));
    assert!(!g.on_ground);
    // The chunk is the one of the request's position, not the record's.
    assert!(done.recentered);
    assert_eq!(g.center, Some((18, 18)));
    let (at, yaw, pitch) = position_sent(&mine);
    assert_eq!((at, yaw, pitch), ([300.5, 64.0, 300.5], 90.0, 20.0));
}

#[test]
fn without_the_requests_fields_the_records_place_is_taken() {
    let (record, mut hub, mine) = held_with_a_record_at([10.5, 70.0, -3.25], Some((0, 0)));
    import_player(
        &mut hub,
        UUID_N,
        &serde_json::json!({ "record": record, "place": false }),
    )
    .unwrap();
    assert_eq!(hub.guests[0].position, [10.5, 70.0, -3.25]);
    assert_eq!(position_sent(&mine).0, [10.5, 70.0, -3.25]);
}

#[test]
fn a_pitch_is_taken_modulo_a_turn_then_cut_to_a_quarter_turn() {
    // Entity.setXRot: Math.clamp(pitch % 360, -90, 90); setYRot keeps the yaw as it is.
    for (asked, yaw, pitch) in [
        ([10.0, 120.0], 10.0, 90.0),
        ([10.0, -120.0], 10.0, -90.0),
        ([10.0, 370.0], 10.0, 10.0),
        ([-30.0, -350.0], -30.0, -90.0),
        ([725.0, 45.0], 725.0, 45.0),
    ] {
        let (record, mut hub, _mine) = held_with_a_record_at([10.5, 70.0, -3.25], None);
        let request = serde_json::json!({ "record": record, "place": false, "rotation": asked });
        import_player(&mut hub, UUID_N, &request).unwrap();
        assert_eq!(
            (hub.guests[0].yaw, hub.guests[0].pitch),
            (yaw, pitch),
            "{asked:?}"
        );
    }
}

/// Every refusal leaves the held player as it was and tells its client nothing.
#[test]
fn a_place_that_is_not_one_is_refused_and_nothing_changes() {
    let (record, mut hub, mine) = held_with_a_record_at([10.5, 70.0, -3.25], Some((0, 0)));
    let before = crate::lan::playerdata::player_tag(&hub.guests[0]);
    let place = hub.guests[0].position;
    let with = |extra: serde_json::Value| {
        let mut r = serde_json::json!({ "record": record.clone(), "place": false });
        for (k, v) in extra.as_object().unwrap() {
            r[k] = v.clone();
        }
        r
    };
    let cases = [
        (
            "beyond the world",
            with(serde_json::json!({ "position": [40_000_000.0, 64.0, 0.0] })),
        ),
        (
            "far below",
            with(serde_json::json!({ "position": [0.0, -40_000_000.0, 0.0] })),
        ),
        (
            "two numbers",
            with(serde_json::json!({ "position": [1.0, 2.0] })),
        ),
        (
            "a string",
            with(serde_json::json!({ "position": ["a", "b", "c"] })),
        ),
        ("not a list", with(serde_json::json!({ "position": 5 }))),
        (
            "rotation of one",
            with(serde_json::json!({ "rotation": [1.0] })),
        ),
        (
            "a rotation past what a float holds",
            with(serde_json::json!({ "rotation": [1e39, 1e39] })),
        ),
        (
            "a velocity that is not three numbers",
            with(serde_json::json!({ "velocity": [0.25, "up", 0.0] })),
        ),
        (
            "on_ground a number",
            with(serde_json::json!({ "on_ground": 1 })),
        ),
        (
            "the position part left out",
            with(serde_json::json!({ "position": [1.0, 64.0, 1.0], "parts": ["inventory"] })),
        ),
    ];
    for (what, request) in &cases {
        let error = import_player(&mut hub, UUID_N, request).expect_err(what);
        assert!(!error.is_empty(), "{what}");
        let g = &hub.guests[0];
        assert!(
            g.held && !g.imported,
            "{what}: the player must still be held and not imported"
        );
        assert_eq!(g.position, place, "{what}");
        assert_eq!(
            crate::lan::playerdata::player_tag(g),
            before,
            "{what}: nothing may change"
        );
    }
    assert_eq!(
        ids(&mine),
        Vec::<i32>::new(),
        "a refusal tells the client nothing"
    );
}

#[test]
fn a_position_is_finite_and_inside_the_worlds_limit() {
    use crate::lan::import::check_position_for_tests as check;
    assert!(check([0.0, 64.0, 0.0]));
    // Entity.load's clamp: 3.0000512E7 on x and z, 2.0E7 on y.
    assert!(check([-30_000_512.0, -64.0, 30_000_512.0]));
    assert!(check([0.0, -20_000_000.0, 0.0]));
    assert!(!check([30_000_512.5, 64.0, 0.0]));
    assert!(!check([0.0, 20_000_000.5, 0.0]));
    assert!(!check([f64::NAN, 64.0, 0.0]));
    assert!(!check([0.0, f64::INFINITY, 0.0]));
    assert!(!check([0.0, 64.0, f64::NEG_INFINITY]));
}

/// The request's velocity is the body's from now on, a component over 10 blocks a tick
/// taken as 0 as `Entity.load` takes a saved `Motion`; it belongs to the position part.
#[test]
fn the_requests_velocity_is_taken_with_the_position() {
    let (record, mut hub, _mine) = held_with_a_record_at([10.5, 70.0, -3.25], None);
    let request = serde_json::json!({
        "record": record,
        "place": false,
        "velocity": [0.25, -0.0784, 12.0],
    });
    import_player(&mut hub, UUID_N, &request).unwrap();
    let body = hub.guests[0].loaded_body.unwrap();
    assert_eq!(body.velocity, [0.25, -0.0784, 0.0]);
    let alone = serde_json::json!({
        "record": record,
        "parts": ["inventory"],
        "velocity": [0.0, 0.0, 0.0],
    });
    let error = import_player(&mut hub, UUID_N, &alone).unwrap_err();
    assert!(error.contains("belong to the position part"), "{error}");
}

// ---- the lines of the log ------------------------------------------------

use super::{dropped_line, held_line, placed_line, request_log};
use serde_json::json;

#[test]
fn a_refused_request_is_a_warning_with_the_reason() {
    let reply = json!({ "error": "that player is riding" });
    let (level, line) = request_log(
        "player-export",
        Some("Alex"),
        &format!("{UUID} freeze"),
        &reply,
    );
    assert_eq!(level, "WARN");
    assert_eq!(
        line,
        "player-export Alex (123e4567-e89b-12d3-a456-426614174000): refused: that player is riding"
    );
}

#[test]
fn an_accepted_request_says_what_it_did_and_never_writes_the_record() {
    let id = UUID.replace('-', "");
    let (level, line) = request_log(
        "player-expect",
        None,
        &format!("{id} 30"),
        &json!({"ok": true, "renewed": true, "ttl_seconds": 30}),
    );
    assert_eq!(level, "INFO");
    assert_eq!(
        line,
        "player-expect 123e4567-e89b-12d3-a456-426614174000: ok, expected for 30 s (renewed)"
    );
    // 8 base64 characters are 6 bytes.
    let reply = json!({"ok": true, "record": {"player": "AAAAAAAA", "name": "Alex", "handover": "0123456789abcdef0123456789abcdef"}});
    let (_, line) = request_log(
        "player-export",
        Some("Alex"),
        &format!("{UUID} freeze"),
        &reply,
    );
    assert!(
        line.ends_with("ok, record of 6 bytes, frozen, hand-over 0123456789abcdef0123456789abcdef"),
        "{line}"
    );
    // An export without freeze is a read.
    let read = json!({"ok": true, "record": {"player": "AAAAAAAA", "handover": null}});
    let (_, line) = request_log("player-export", None, UUID, &read);
    assert!(line.ends_with("ok, record of 6 bytes, a read"), "{line}");
    assert!(
        !line.contains("AAAA"),
        "the record itself must not be written: {line}"
    );
    let reply = json!({"ok": true, "handover": "0123456789abcdef0123456789abcdef", "parts": ["inventory", "experience"], "placed": false, "announced": true, "recentered": true});
    let (_, line) = request_log(
        "player-import",
        Some("Alex"),
        &format!("{UUID} {{\"record\":{{}}}}"),
        &reply,
    );
    assert!(
        line.ends_with(
            "ok, parts inventory,experience, placed false, announced true, recentered true, hand-over 0123456789abcdef0123456789abcdef"
        ),
        "{line}"
    );
    assert!(
        !line.contains("record"),
        "the request body must not be written: {line}"
    );
    let (_, line) = request_log(
        "player-release",
        Some("Alex"),
        &format!("{UUID} 0123456789abcdef0123456789abcdef moved"),
        &json!({"ok": true, "released": "moved", "announced": false}),
    );
    assert!(
        line.ends_with("ok, moved, announced false, hand-over 0123456789abcdef0123456789abcdef"),
        "{line}"
    );
    let (_, line) = request_log(
        "player-drop",
        None,
        UUID,
        &json!({"ok": true, "held": true, "expected": false}),
    );
    assert!(line.ends_with("ok, held true, expected false"), "{line}");
    let (_, line) = request_log(
        "player-drop",
        None,
        &format!("{UUID} 0123456789abcdef0123456789abcdef"),
        &json!({"ok": true, "held": true, "expected": false}),
    );
    assert!(
        line.ends_with("ok, held true, expected false, hand-over 0123456789abcdef0123456789abcdef"),
        "{line}"
    );
    let (_, line) = request_log(
        "player-confirm",
        None,
        &format!("{UUID} 0123456789abcdef0123456789abcdef"),
        &json!({"ok": true, "placed": true, "announced": true}),
    );
    assert!(
        line.ends_with("ok, placed, announced true, hand-over 0123456789abcdef0123456789abcdef"),
        "{line}"
    );
}

#[test]
fn a_request_without_a_readable_id_is_logged_as_typed() {
    let (level, line) = request_log(
        "player-drop",
        None,
        "nonsense",
        &json!({"error": "player-drop needs the player's unique id"}),
    );
    assert_eq!(level, "WARN");
    assert!(
        line.starts_with("player-drop \"nonsense\": refused"),
        "{line}"
    );
}

#[test]
fn the_lines_of_a_held_player_never_say_it_joined_or_left() {
    assert_eq!(
        held_line("Alex"),
        "Alex is held: it arrives from another server"
    );
    assert_eq!(
        placed_line("Alex"),
        "Alex placed: it has arrived from another server"
    );
    let dropped = dropped_line("Alex", "dropped before its hand-over");
    assert_eq!(
        dropped,
        "Alex was dropped while held: dropped before its hand-over"
    );
    for line in [held_line("Alex"), dropped] {
        assert!(
            !line.contains("joined the game") && !line.contains("left the game"),
            "{line}"
        );
    }
}

// ---- the view follows the imported position ------------------------------
