#[test]
fn configuration_holds_mod_payload_negotiation_until_server_initiates() {
    use horizon_protocol::payload_negotiation::{Flow, Phase, RegistrationPhase};
    let mut builder = Manifest::builder();
    builder
        .register(
            RegistrationPhase::Play,
            "test:mod_payload",
            Flow::ToServer,
            "1",
            true,
        )
        .unwrap();
    let manifest = builder.finish().unwrap();
    let local = crate::raw_payloads::Local::for_manifest(manifest.clone());
    assert!(local.has_mod_declarations());

    let (root, data) = empty_item_data("hold-mod-payload-negotiation");
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    let (mut reader, writer) = Connection::local(client).split();
    reader
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let shared_writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
    let client_writer = shared_writer.clone();
    let payloads = crate::raw_payloads::Transport::new(local, crate::raw_payloads::Side::Client);
    let client_payloads = payloads.clone();
    let thread = std::thread::spawn(move || {
        let (send, _events) = event_channel();
        configure(
            &mut reader,
            &client_writer,
            &Arc::new(AtomicBool::new(true)),
            &Language::new(),
            &send,
            &Cookies::default(),
            &data,
            &client_payloads,
            true,
        )
    });

    let mut server = Connection::local(server);
    server
        .reader
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();

    // Before the server initiates negotiation, a Ping must be answered first
    // with no unsolicited horizon:payloads or horizon:build packets ahead of it.
    server
        .send(&cfg::Clientbound::Ping(cfg::Ping { id: 42 }).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::Pong(cfg::Ping { id: 42 }),
        "client sent negotiation traffic before the server initiated it"
    );

    // Once the server sends a Query, the client answers with its build and declarations.
    server
        .send(
            &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: CHANNEL.into(),
                data: Control::Query.encode().unwrap(),
            })
            .encode(),
        )
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: crate::build_mismatch::CHANNEL.into(),
            data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
        })
    );
    let (id, body) = server.recv().unwrap();
    match cfg::Serverbound::decode(id, &body).unwrap() {
        cfg::Serverbound::CustomPayload(p) if p.channel == CHANNEL => {
            assert_eq!(
                Control::decode(&p.data).unwrap(),
                Control::Offer(manifest.clone())
            );
        }
        other => panic!("expected payload negotiation offer, got {other:?}"),
    }

    // Complete the exchange and finish configuration.
    server
        .send(
            &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: CHANNEL.into(),
                data: Control::Offer(manifest).encode().unwrap(),
            })
            .encode(),
        )
        .unwrap();
    server
        .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
        .unwrap();
    let (id, body) = server.recv().unwrap();
    assert_eq!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::FinishConfiguration(Empty)
    );

    if let Err(error) = thread.join().unwrap() {
        panic!("configuration failed: {}", error.text);
    }
    let epoch = payloads.epoch().unwrap();
    assert!(!epoch.peer.silent());
    assert_eq!(
        epoch
            .peer
            .can_send(Phase::Play, &mod_api::PayloadId("test:mod_payload".into())),
        Ok(())
    );
    drop(shared_writer);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn configuration_keeps_mod_lists_private_until_the_server_identifies_as_horizon() {
    // Each brand's configuration completes and reinstalls the
    // process-global synced looks: keep it out of the looks tests.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    #[derive(Clone, Copy)]
    enum ModListReply {
        Ignored,
        Echo,
        Incompatible,
    }
    for (case, server_brand, expected_mods, mod_list_reply, matching_mods) in [
        ("vanilla", "vanilla", false, ModListReply::Ignored, false),
        (
            "vanilla-velocity",
            "vanilla (Velocity)",
            false,
            ModListReply::Ignored,
            false,
        ),
        (
            "horizon-custom",
            "horizon (custom)",
            false,
            ModListReply::Ignored,
            false,
        ),
        (
            "horizon-proxy",
            "horizon (Proxy)",
            false,
            ModListReply::Ignored,
            false,
        ),
        ("horizon", "horizon", true, ModListReply::Echo, true),
        (
            "horizon-velocity",
            "horizon (Velocity)",
            true,
            ModListReply::Echo,
            true,
        ),
        (
            "horizon-no-reply",
            "horizon",
            true,
            ModListReply::Ignored,
            false,
        ),
        (
            "horizon-incompatible",
            "horizon",
            true,
            ModListReply::Incompatible,
            false,
        ),
    ] {
        let (root, data) = empty_item_data(&format!("mod-list-{case}"));
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // configure queues its final ACK asynchronously. Keep its writer alive
        // until the peer has received that ACK, just as the real connection
        // retains it for play; dropping the last owner closes the pipe.
        let shared_writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let client_writer = shared_writer.clone();
        let thread = std::thread::spawn(move || {
            let (send, _events) = event_channel();
            configure(
                &mut reader,
                &client_writer,
                &Arc::new(AtomicBool::new(true)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &data,
                &crate::raw_payloads::Transport::empty(),
                true,
            )
        });
        let mut server = Connection::local(server);
        server
            .reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // A payload alone must not solicit private identities.
        server
            .send(
                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: horizon_protocol::mod_list::CHANNEL.into(),
                    data: horizon_protocol::mod_list::encode(&[]),
                })
                .encode(),
            )
            .unwrap();
        server
            .send(&cfg::Clientbound::Ping(cfg::Ping { id: 17 }).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::Pong(cfg::Ping { id: 17 }),
            "an unidentified server received a mod announcement"
        );
        let mut brand = horizon_protocol::buf::Writer::new();
        brand.string(server_brand);
        server
            .send(
                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: brand.data,
                })
                .encode(),
            )
            .unwrap();
        if expected_mods {
            server
                .send(
                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data: Control::Query.encode().unwrap(),
                    })
                    .encode(),
                )
                .unwrap();
        }
        server
            .send(
                &cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                    .encode(),
            )
            .unwrap();
        let mut declared_mods = false;
        let mut saw_offer = false;
        loop {
            let (id, body) = server.recv().unwrap();
            match cfg::Serverbound::decode(id, &body).unwrap() {
                cfg::Serverbound::CustomPayload(p)
                    if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
                {
                    if Control::decode(&p.data).unwrap() == Control::Query {
                        server
                            .send(
                                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                                    channel: CHANNEL.into(),
                                    data: Control::Offer(Manifest::default()).encode().unwrap(),
                                })
                                .encode(),
                            )
                            .unwrap();
                    } else {
                        saw_offer = true;
                    }
                }
                cfg::Serverbound::CustomPayload(p)
                    if p.channel == horizon_protocol::mod_list::CHANNEL =>
                {
                    declared_mods = true;
                    let reply = match mod_list_reply {
                        ModListReply::Ignored => None,
                        ModListReply::Echo => Some(p.data.clone()),
                        ModListReply::Incompatible => {
                            use horizon_protocol::mod_list::{Entry, Side};
                            let mut list = horizon_protocol::mod_list::local();
                            if let Some(first) = list.iter_mut().find(|e| e.side == Side::Both) {
                                first.version = if first.version == "incompatible" {
                                    "other".into()
                                } else {
                                    "incompatible".into()
                                };
                            } else {
                                list.push(Entry {
                                    id: "incompatible".into(),
                                    version: "1".into(),
                                    side: Side::Both,
                                });
                            }
                            Some(horizon_protocol::mod_list::encode(&list))
                        }
                    };
                    if let Some(data) = reply {
                        server
                            .send(
                                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                                    channel: p.channel,
                                    data,
                                })
                                .encode(),
                            )
                            .unwrap();
                    }
                }
                cfg::Serverbound::SelectKnownPacks(_) => break,
                _ => {}
            }
        }
        assert_eq!(declared_mods, expected_mods, "{case}");
        assert_eq!(saw_offer, expected_mods, "{case}");
        server
            .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::FinishConfiguration(Empty)
        );
        let registries = thread
            .join()
            .unwrap()
            .unwrap_or_else(|reason| panic!("configuration failed: {}", reason.text));
        assert_eq!(registries.matching_mods, matching_mods, "{case}");
        drop(shared_writer);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_login_reason_repeating_its_argument_stays_bounded() {
    let pattern = "%1$s".repeat(16_000);
    let mut v = serde_json::json!({ "text": "A" });
    for _ in 0..3 {
        v = serde_json::json!({ "translate": "x.unknown", "fallback": pattern, "with": [v] });
    }
    let v = serde_json::json!({ "text": "", "extra": [v.clone(), v] });
    let text = json_text(&v, &Language::default());
    assert!(text.len() <= horizon_protocol::text::MAX_TEXT);
}

#[test]
fn login_reason_joins_empty_root_text_with_nested_extra() {
    let raw =
        r#"{"text":"","extra":[{"text":"Server "},{"text":"restarting","extra":[{"text":"!"}]}]}"#;
    let reason = Reason::component(raw, &Language::default());
    assert_eq!(reason.text, "Server restarting!");
    assert_eq!(reason.key, None);
}

#[test]
fn login_reason_supports_keybind_and_leaves_unresolved_selector_score_and_null_empty() {
    let mut lang = Language::default();
    lang.insert("key.jump".into(), "Space".into());
    let v = serde_json::json!({
        "text": "",
        "extra": [
            { "keybind": "key.jump" },
            " ",
            { "selector": "@p" },
            { "score": { "name": "Alex" } },
            null
        ]
    });
    assert_eq!(json_text(&v, &lang), "Space ");
}

#[test]
fn login_reason_valid_empty_components_stay_blank() {
    assert_eq!(Reason::component(r#""""#, &Language::default()).text, "");
    assert_eq!(
        Reason::component(r#"{"text":""}"#, &Language::default()).text,
        ""
    );
    assert_eq!(
        Reason::component(r#"{"selector":"@p"}"#, &Language::default()).text,
        ""
    );
    assert_eq!(
        Reason::component(r#"{"score":{"name":"Alex"}}"#, &Language::default()).text,
        ""
    );
}

#[test]
fn login_reason_array_component_preserves_translate_key() {
    let mut lang = Language::default();
    lang.insert(
        "multiplayer.disconnect.kicked".into(),
        "Kicked by an operator".into(),
    );
    let raw = r#"[{"translate":"multiplayer.disconnect.kicked"},{"text":": Maintenance"}]"#;
    let reason = Reason::component(raw, &lang);
    assert_eq!(reason.text, "Kicked by an operator: Maintenance");
    assert_eq!(reason.key.as_deref(), Some("multiplayer.disconnect.kicked"));
}

#[test]
fn login_reason_deeply_nested_extra_stops_at_depth_limit() {
    let mut v = serde_json::json!({ "text": "deep" });
    for _ in 0..40 {
        v = serde_json::json!({ "text": "", "extra": [v] });
    }
    assert_eq!(json_text(&v, &Language::default()), "");
}

#[test]
fn login_reason_empty_unknown_object_falls_back_to_raw_json() {
    let raw = r#"{"custom":"unexpected_kick_payload"}"#;
    let reason = Reason::component(raw, &Language::default());
    assert_eq!(reason.text, raw);
}

fn pack(namespace: &str, id: &str, version: &str) -> cfg::KnownPack {
    cfg::KnownPack {
        namespace: namespace.into(),
        id: id.into(),
        version: version.into(),
    }
}

#[test]
fn the_client_knows_vanilla_core_pack_of_its_own_version_only() {
    let core = pack("minecraft", "core", horizon_protocol::GAME_VERSION);
    let offered = vec![
        core.clone(),
        pack(
            "minecraft",
            "trade_rebalance",
            horizon_protocol::GAME_VERSION,
        ),
        pack("example", "server_pack", "1"),
    ];
    assert_eq!(select_known_packs(offered), vec![core]);
    assert_eq!(
        select_known_packs(vec![pack("minecraft", "core", "1.21.11")]),
        vec![]
    );
    assert_eq!(select_known_packs(vec![]), vec![]);
}

/// #27794: an older server's entry the client can't read gives way to the client's own copy,
/// in its place, unless there is no better copy or the registry must be the server's.
#[test]
fn an_unreadable_entry_gives_way_to_the_clients_own_copy() {
    use crate::lan::data::world::{Definitions, Refused};
    let root = tempfile::tempdir().unwrap();
    for (kind, json) in [
        (
            "timeline",
            r#"{"clock": "overworld", "period_ticks": 24000}"#,
        ),
        ("dimension_type", r#"{"min_y": 0}"#),
    ] {
        let dir = root.path().join("data/minecraft").join(kind);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("day.json"), json).unwrap();
    }
    let entry = |id: &str, data: Tag| cfg::RegistryEntry {
        id: id.into(),
        data: Some(data),
    };
    let clock = |clock: Tag| Tag::compound([("clock", clock)]);
    let overworld = || clock(Tag::String("minecraft:overworld".into()));
    // The unreadable timeline stands between two others.
    let sent = |broken: &str| {
        let mut registries = Dynamic::default();
        for (registry, entries) in [
            (
                "world_clock",
                vec![entry(
                    "minecraft:overworld",
                    Tag::Compound(Default::default()),
                )],
            ),
            (
                "timeline",
                vec![
                    entry("limbo:first", overworld()),
                    entry(broken, clock(Tag::Int(7))),
                    entry("limbo:last", overworld()),
                ],
            ),
            (
                "dimension_type",
                vec![entry("minecraft:day", Tag::Compound(Default::default()))],
            ),
        ] {
            registries.add(cfg::RegistryData {
                registry: format!("minecraft:{registry}"),
                entries,
            });
        }
        registries
    };
    let registries = sent("minecraft:day");
    let error = Definitions::received(&registries).err().unwrap();
    let (kind, fixed) = with_own_entry(&registries, &*error, root.path()).unwrap();
    assert_eq!(kind, "timeline");
    for (id, name) in ["limbo:first", "minecraft:day", "limbo:last"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(fixed.name("minecraft:timeline", id as i32), Some(name));
    }
    let timelines = Definitions::received(&fixed).unwrap().timelines;
    assert_eq!(timelines["minecraft:day"].period, Some(24000));
    assert_eq!(timelines["limbo:last"].period, None);

    // The client's own copy failing too, no copy at all, and a dimension type.
    assert!(with_own_entry(&fixed, &*error, root.path()).is_none());
    let registries = sent("limbo:day");
    let error = Definitions::received(&registries).err().unwrap();
    assert!(with_own_entry(&registries, &*error, root.path()).is_none());
    let refused = Refused::new("dimension_type", "minecraft:day", "unreadable");
    assert!(with_own_entry(&registries, &refused, root.path()).is_none());
}

#[test]
fn a_known_entry_takes_its_data_from_the_clients_pack() {
    let root = std::env::temp_dir().join(format!("hz-known-entries-{}", std::process::id()));
    let dir = root.join("data/minecraft/damage_type");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("in_fire.json"),
        br#"{"message_id": "inFire", "exhaustion": 0.1, "scaling": "when_caused_by_living_non_player"}"#,
    )
    .unwrap();
    let sent = Tag::compound(vec![(
        "message_id",
        Tag::String(JavaString::from("custom")),
    )]);
    let mut r = cfg::RegistryData {
        registry: "minecraft:damage_type".into(),
        entries: vec![
            cfg::RegistryEntry {
                id: "minecraft:in_fire".into(),
                data: None,
            },
            cfg::RegistryEntry {
                id: "minecraft:custom".into(),
                data: Some(sent.clone()),
            },
            cfg::RegistryEntry {
                id: "minecraft:missing".into(),
                data: None,
            },
        ],
    };
    fill_known_entries(&mut r, &root);
    std::fs::remove_dir_all(&root).unwrap();
    let Some(Tag::Compound(filled)) = &r.entries[0].data else {
        panic!("in_fire was not filled: {:?}", r.entries[0].data);
    };
    assert_eq!(
        filled.get(&JavaString::from("message_id")),
        Some(&Tag::String(JavaString::from("inFire")))
    );
    // Data the server sent stays; an entry the client has no file for stays empty.
    assert_eq!(r.entries[1].data, Some(sent));
    assert_eq!(r.entries[2].data, None);
}

#[test]
fn a_velocity_suffix_is_still_a_horizon_server() {
    assert!(horizon_server_brand("horizon"));
    assert!(horizon_server_brand("horizon (Velocity)"));
    assert!(!horizon_server_brand("horizon (custom)"));
    assert!(!horizon_server_brand("horizon (Proxy)"));
    assert!(!horizon_server_brand("vanilla"));
    assert!(!horizon_server_brand("horizonx"));
    assert!(!horizon_server_brand("horizon("));
    assert!(!horizon_server_brand(""));
}

/// Launchers find the last server joined in `latest.log` by vanilla's line.
#[test]
fn the_connecting_line_is_vanillas() {
    let line = |address: &str| {
        let (host, port) = horizon_protocol::servers::parse_address(address).unwrap();
        connecting_line(&host, port)
    };
    assert_eq!(
        line("play.example.net"),
        "Connecting to play.example.net, 25565"
    );
    assert_eq!(
        line("play.example.net:25577"),
        "Connecting to play.example.net, 25577"
    );
    assert_eq!(line("[::1]:25566"), "Connecting to ::1, 25566");
}
