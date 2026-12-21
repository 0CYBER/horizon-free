/// A panel allowlist toggle stores the typed `[server]` setting (which
/// becomes vanilla's `white-list`), not an ignored `[properties]` key.
#[test]
fn an_allowlist_toggle_stores_the_typed_setting() {
    use horizon_server_launch::config;
    assert_eq!(super::allowlist_field("use_allowlist"), "whitelist");
    assert_eq!(
        super::allowlist_field("enforce_allowlist"),
        "enforce_whitelist"
    );
    let dir = std::env::temp_dir().join(format!("hz-allowlist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
    super::mirror_allowlist(&dir, "use_allowlist", false).unwrap();
    let loaded = config::Config::load(&dir).unwrap();
    assert!(!loaded.server.whitelist, "the typed setting changes");
    let text = std::fs::read_to_string(dir.join(config::FILE)).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    assert!(
        doc.get("properties")
            .and_then(|p| p.get("whitelist"))
            .is_none(),
        "no extra key under [properties]"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_player_id_must_be_a_whole_uuid() {
    use super::player_dto;
    let id = |s: &str| player_dto(&serde_json::json!({ "id": s })).map(|(id, _)| id);
    let want = Some(0x0123_4567_89ab_cdef_0123_4567_89ab_cdefu128);
    assert_eq!(id("01234567-89ab-cdef-0123-456789abcdef").unwrap(), want);
    assert_eq!(id("01234567-89AB-CDEF-0123-456789ABCDEF").unwrap(), want);
    for bad in [
        // PlayerDto reads its id with UUIDUtil.STRING_CODEC (UUID.fromString): vanilla answers
        // `Invalid UUID string` for the 32 undashed digits.
        "0123456789abcdef0123456789abcdef",
        "abc",
        "1",
        "+123456789abcdef0123456789abcdef",
        "0123-4567-89ab-cdef-0123456789abcdef",
        "01234567-89ab-cdef-0123-456789abcdeg",
        "",
    ] {
        assert!(id(bad).is_err(), "{bad:?} is no UUID");
    }
}

use super::*;

/// `Message.CODEC` reads `translatableParams` with `Codec.STRING.listOf().lenientOptionalFieldOf`: a
/// list of strings is the parameters, as plain text; anything else (an entry that is a component or a
/// number, or no list) is as if no parameters were sent. Never a selector, score or nbt component that
/// tellraw would resolve with the console's rights.
#[test]
fn translatable_parameters_are_plain_text() {
    let component_of = |params: Value| {
        component(&json!({
            "translatable": "chat.type.announcement",
            "translatableParams": params,
        }))
        .unwrap()
    };
    assert_eq!(
        component_of(json!(["Server", "@e"])),
        json!({"translate": "chat.type.announcement",
            "with": [{"text": "Server"}, {"text": "@e"}]})
    );
    // Vanilla's codec gives `translation{key='chat.type.announcement', args=[]}` for each of these.
    for params in [
        json!(["Server", {"selector": "@e"}, 3]),
        json!(["Server", 3]),
        json!([{"score": {"name": "@s", "objective": "x"}}]),
        json!("Server"),
    ] {
        assert_eq!(
            component_of(params.clone()),
            json!({"translate": "chat.type.announcement"}),
            "{params}"
        );
    }
}

/// `PlayerService.kick` disconnects with the converted component itself: a
/// translatable message keeps its key and string parameters, a literal (even an
/// empty one, or one holding a selector) stays literal text, and a message with
/// neither is null, for the game's default kicked component.
#[test]
fn a_kick_carries_its_component_to_the_game() {
    let player = json!({ "name": "Kim0" });
    let request = |message: Value| {
        kick_request(&json!({ "player": player.clone(), "message": message })).unwrap()
    };
    assert_eq!(
        request(json!({
            "translatable": "multiplayer.disconnect.kicked",
            "translatableParams": ["again", "@a"],
        })),
        json!({
            "method": "players/kick",
            "player": { "id": null, "name": "Kim0" },
            "message": {
                "translate": "multiplayer.disconnect.kicked",
                "with": [{ "text": "again" }, { "text": "@a" }],
            },
        })
    );
    assert_eq!(
        request(json!({ "literal": "" }))["message"],
        json!({ "text": "" }),
        "an empty literal is an empty component, not the default"
    );
    assert_eq!(
        request(json!({ "literal": "@a\nbye" }))["message"],
        json!({ "text": "@a\nbye" }),
        "a selector is text here, and a newline is JSON data, not a console line"
    );
    assert_eq!(request(json!({}))["message"], Value::Null);
    assert_eq!(
        kick_request(&json!({ "player": player })).unwrap()["message"],
        Value::Null
    );
    assert_eq!(
        kick_request(&json!({
            "player": { "id": "93e029a5-04a0-349d-90b2-f7e145b2644f" },
        }))
        .unwrap()["player"],
        json!({ "id": "93e029a504a0349d90b2f7e145b2644f", "name": null }),
        "a dashed UUID reaches the game in the undashed form it parses"
    );
}

fn shared() -> std::sync::Arc<Shared> {
    let dir = std::env::temp_dir().join(format!(
        "horizon-management-methods-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    Shared::with_install(&dir, None)
}

/// The interval is live at once, and server.properties and server.toml's `[properties]` keep it, so
/// that a restart reads it back (what the parity harness compares with vanilla's).
#[test]
fn the_status_heartbeat_interval_is_live_and_kept() {
    let shared = shared();
    let dir = shared.dir.clone();
    std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
    std::fs::write(
        dir.join(crate::config::PROPERTIES),
        "#Minecraft server properties
status-heartbeat-interval=0
",
    )
    .unwrap();
    assert_eq!(status_heartbeat_interval(&shared, 30).unwrap(), json!(30));
    assert_eq!(management::heartbeat_seconds(&shared), 30);
    let properties = std::fs::read_to_string(dir.join(crate::config::PROPERTIES)).unwrap();
    assert!(
        properties.contains("status-heartbeat-interval=30"),
        "{properties}"
    );
    let toml = std::fs::read_to_string(dir.join(crate::config::FILE)).unwrap();
    assert!(toml.contains("status-heartbeat-interval = 30"), "{toml}");
    // Vanilla keeps any int, and schedules nothing for 0 or less.
    assert_eq!(status_heartbeat_interval(&shared, -5).unwrap(), json!(-5));
    assert_eq!(management::heartbeat_seconds(&shared), -5);
    // A value that is no integer is refused before anything changes.
    assert!(management_int(&json!("yes")).is_err());
    assert_eq!(management::heartbeat_seconds(&shared), -5);
    // -5 cancelled the running 30 s heartbeat: vanilla cannot cancel it again, so it refuses every
    // later set, answers with the interval in force and keeps nothing.
    assert_eq!(status_heartbeat_interval(&shared, 30).unwrap(), json!(-5));
    assert_eq!(management::heartbeat_seconds(&shared), -5);
    let properties = std::fs::read_to_string(dir.join(crate::config::PROPERTIES)).unwrap();
    assert!(
        properties.contains("status-heartbeat-interval=-5"),
        "{properties}"
    );
}

/// Vanilla schedules the heartbeat before storing the property, and
/// `Settings.store` only logs a failure: an unreadable server.properties
/// leaves the new interval in force and the file (and server.toml) alone.
#[cfg(unix)]
#[test]
fn heartbeat_update_does_not_replace_unreadable_properties() {
    let shared = shared();
    assert!(management::set_heartbeat_seconds(&shared, 15));
    let toml = shared.dir.join(crate::config::FILE);
    std::fs::write(&toml, crate::config::TEMPLATE).unwrap();
    let properties = shared.dir.join(crate::config::PROPERTIES);
    // These fail to read even as root, but an atomic rename could still replace either.
    for target in [crate::config::PROPERTIES, "missing.properties"] {
        std::os::unix::fs::symlink(target, &properties).unwrap();

        assert_eq!(status_heartbeat_interval(&shared, 0).unwrap(), json!(0));
        assert_eq!(management::heartbeat_seconds(&shared), 0);
        assert_eq!(
            std::fs::read_link(&properties).unwrap().as_path(),
            std::path::Path::new(target)
        );
        std::fs::remove_file(&properties).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&toml).unwrap(),
        crate::config::TEMPLATE
    );
    std::fs::remove_dir_all(&shared.dir).unwrap();
}

/// A set to 0 or less with no heartbeat running cancels nothing, so later sets still apply.
#[test]
fn a_heartbeat_never_started_can_still_be_set() {
    let shared = shared();
    let dir = shared.dir.clone();
    std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
    std::fs::write(
        dir.join(crate::config::PROPERTIES),
        "#Minecraft server properties
status-heartbeat-interval=0
",
    )
    .unwrap();
    assert_eq!(status_heartbeat_interval(&shared, 0).unwrap(), json!(0));
    assert_eq!(status_heartbeat_interval(&shared, 45).unwrap(), json!(45));
    assert_eq!(management::heartbeat_seconds(&shared), 45);
}

#[test]
fn a_change_of_a_list_is_the_notification_vanilla_sends() {
    let id = "93e029a5-04a0-349d-90b2-f7e145b2644f";
    let event = |fields: Value| {
        let mut event = json!({ "name": "Kim0", "uuid": id });
        event
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        event
    };
    let player = json!({ "id": id, "name": "Kim0" });
    let note = |kind, fields| list_notification(kind, &event(fields)).unwrap();
    assert_eq!(
        note(
            "operators_added",
            json!({ "level": 3, "bypassesPlayerLimit": true })
        ),
        (
            "notification/operators/added",
            json!({ "player": player, "permissionLevel": 3, "bypassesPlayerLimit": true })
        )
    );
    assert_eq!(
        note(
            "operators_removed",
            json!({ "level": 4, "bypassesPlayerLimit": false })
        )
        .0,
        "notification/operators/removed"
    );
    assert_eq!(
        note("allowlist_added", json!({})),
        ("notification/allowlist/added", player.clone())
    );
    assert_eq!(
        note("bans_removed", json!({})),
        ("notification/bans/removed", player.clone())
    );
    // A ban says why and until when, as the lists do; no reason or end leaves them out.
    assert_eq!(
        note(
            "bans_added",
            json!({ "reason": "griefing", "source": "Kim", "expires": 1_793_491_200_000_i64 })
        ),
        (
            "notification/bans/added",
            json!({ "player": player, "source": "Kim", "reason": "griefing", "expires": "2026-11-01T00:00:00Z" })
        )
    );
    assert_eq!(
        note(
            "ip_bans_added",
            json!({ "ip": "10.0.0.1", "source": "Rcon", "reason": null, "expires": null })
        ),
        (
            "notification/ip_bans/added",
            json!({ "ip": "10.0.0.1", "source": "Rcon" })
        )
    );
    assert_eq!(
        note("ip_bans_removed", json!({ "ip": "10.0.0.1" })),
        ("notification/ip_bans/removed", json!("10.0.0.1"))
    );
    // A game rule changed: the rule as a typed rule, whose `type` the event keeps as `valueType`.
    assert_eq!(
        note(
            "gamerule",
            json!({ "key": "minecraft:pvp", "valueType": "boolean", "value": false })
        ),
        (
            "notification/gamerules/updated",
            json!({ "key": "minecraft:pvp", "type": "boolean", "value": false })
        )
    );
    assert!(list_notification("kick", &event(json!({}))).is_none());
}

#[test]
fn the_lists_read_as_vanillas_dtos() {
    let shared = shared();
    let dir = &shared.dir;
    std::fs::write(
        dir.join("banned-players.json"),
        r#"[{"uuid":"93e029a5-04a0-349d-90b2-f7e145b2644f","name":"Kim0","created":"2026-10-31 14:00:00 +0000",
                "source":"Management server","expires":"2026-11-01 00:00:00 +0000","reason":"griefing"}]"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("ops.json"),
        r#"[{"uuid":"93e029a5-04a0-349d-90b2-f7e145b2644f","name":"Kim0","level":3,"bypassesPlayerLimit":true}]"#,
    )
    .unwrap();
    let lists = Lists(dir);
    assert_eq!(
        lists.bans(),
        json!([{ "player": { "id": "93e029a5-04a0-349d-90b2-f7e145b2644f", "name": "Kim0" },
                 "source": "Management server", "reason": "griefing", "expires": "2026-11-01T00:00:00Z" }])
    );
    assert_eq!(lists.operators()[0]["permissionLevel"], 3);
    assert_eq!(lists.operators()[0]["bypassesPlayerLimit"], true);
    assert_eq!(lists.allowlist(), json!([]));
    assert_eq!(lists.ip_bans(), json!([]));
}

#[test]
fn list_edits_reach_the_game_checked_and_normalized() {
    let kim = json!({ "id": "93e029a5-04a0-349d-90b2-f7e145b2644f" });
    assert_eq!(
        user_ban(&json!({ "player": kim, "expires": "2027-01-01T00:00:00Z" })).unwrap(),
        json!({ "player": { "id": "93e029a504a0349d90b2f7e145b2644f", "name": null },
                "reason": null, "source": null, "expires": 1798761600000i64 })
    );
    assert!(user_ban(&json!({ "reason": "x" })).is_err());
    assert!(user_ban(&json!({ "player": kim, "expires": "tomorrow" })).is_err());
    assert_eq!(
        ip_ban(&json!({ "ip": "203.0.113.7", "source": "Bot" })).unwrap(),
        json!({ "ip": "203.0.113.7", "reason": null, "source": "Bot", "expires": null })
    );
    assert!(ip_ban(&json!({ "reason": "x" })).is_err());
    assert_eq!(
        incoming_ip_ban(&json!({ "player": { "name": "Kim0" } })).unwrap()["player"]["name"],
        "Kim0"
    );
    assert_eq!(
        operator(&json!({ "player": { "name": "Kim0" }, "permissionLevel": 2 })).unwrap(),
        json!({ "player": { "id": null, "name": "Kim0" }, "permissionLevel": 2, "bypassesPlayerLimit": null })
    );
    // PermissionLevel.INT_CODEC clamps (a_permission_level_is_clamped_as_vanillas_codec_reads_it).
    assert_eq!(
        operator(&json!({ "player": { "name": "Kim0" }, "permissionLevel": 5 })).unwrap()["permissionLevel"],
        4
    );
    assert!(operator(&json!({ "player": { "name": "Kim0" }, "bypassesPlayerLimit": 1 })).is_err());
    assert_eq!(list_or_none(&Value::Null).unwrap(), Vec::<Value>::new());
}

#[test]
fn the_status_says_when_the_game_isnt_up() {
    let shared = shared();
    let reply = crate::management::receive(
        &shared,
        1,
        r#"{"jsonrpc":"2.0","id":null,"method":"server/status"}"#,
    );
    assert_eq!(
        reply.unwrap().unwrap(),
        json!({ "jsonrpc": "2.0", "id": null, "result": {
            "started": false, "version": { "name": "26.4.1", "protocol": 779 } } })
    );
}

/// `PermissionLevel.INT_CODEC` (an `OperatorDto`'s `permissionLevel`, and
/// `serversettings/operator_user_permission_level/set`): `Codec.INT`, then `PermissionLevel.byId`, whose
/// `ByIdMap` clamps. Vanilla's codec gives 5 and 100 as 4, -1 as 0, 2.7 as 2, and refuses "2".
#[test]
fn a_permission_level_is_clamped_as_vanillas_codec_reads_it() {
    for (sent, level) in [
        (json!(5), 4),
        (json!(100), 4),
        (json!(-1), 0),
        (json!(2.0), 2),
        (json!(2.7), 2),
        (json!(4), 4),
    ] {
        assert_eq!(permission_level(&sent).unwrap(), level, "{sent}");
        let op =
            operator(&json!({ "player": { "name": "Kim" }, "permissionLevel": sent })).unwrap();
        assert_eq!(op["permissionLevel"], json!(level), "{sent}");
    }
    for sent in [json!("2"), json!(true)] {
        assert!(permission_level(&sent).is_err(), "{sent}");
        let op = operator(&json!({ "player": { "name": "Kim" }, "permissionLevel": sent }));
        assert!(op.is_err(), "{sent}");
    }
    // No level: the server's default is the game's to fill in.
    let op = operator(&json!({ "player": { "name": "Kim" } })).unwrap();
    assert_eq!(op["permissionLevel"], Value::Null);
}
