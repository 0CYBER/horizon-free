//! Configuration phase exchange, mod-list validation, resource pack and code-of-conduct tasks.
use super::*;

pub(super) fn configure(
    c: &mut Connection,
    shared: &Arc<Shared>,
    (uuid, name, user): (u128, &str, &str),
    properties: Vec<login::Property>,
    behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
    limits: ConfigurationLimits,
    watch: &mut ConfigurationWatch,
) -> Result<Option<Parts>, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    // The steps the client completes by itself, its login acknowledgment first, share one
    // allowance: the watch holds them to it in wall time, and each read to what is left of it.
    let mut automatic = limits.automatic;
    // ServerLoginPacketListenerImpl: memory connections are not compressed.
    let threshold = shared.config.compression_threshold;
    let compress = threshold >= 0 && !c.is_memory();
    // A client before 26.4 compresses as soon as it is told the threshold, both ways.
    let legacy = c.older_client().is_some_and(|v| !v.is_pinned_layout());
    if compress {
        // ClientboundSetupCompressionPacket: the threshold is stored now and applied with the login
        // finished packet's options.
        c.send(
            &login::Clientbound::SetupCompression(login::SetupCompression { threshold }).encode(),
        )
        .map_err(e)?;
        if legacy {
            c.set_compression(threshold);
        }
        REMOTE_THRESHOLD.store(threshold, Ordering::Relaxed);
    }
    c.send(
        &login::Clientbound::LoginFinished(login::LoginFinished {
            profile: login::GameProfile {
                uuid,
                name: name.to_owned(),
                properties: properties.clone(),
            },
            session: shared.session_id(),
            options: if compress { OPTION_COMPRESSION } else { 0 },
        })
        .encode(),
    )
    .map_err(e)?;
    let (id, payload) = recv_acknowledgment(c, &mut automatic)?;
    match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::LoginAcknowledged(_) => {}
        // handleCustomQueryPacket and handleCookieResponse: this server sends no query and no
        // cookie request here, so an answer is unexpected (DISCONNECT_UNEXPECTED_QUERY).
        login::Serverbound::CustomQueryAnswer(_) | login::Serverbound::CookieResponse(_) => {
            let reason = translatable("multiplayer.disconnect.unexpected_query_response", &[]);
            let text = refuse(c, shared, "Server thread", user, &reason);
            lost(shared, user, &text);
            return Ok(None);
        }
        _ => return Err("unexpected packet during login".into()),
    }
    // The acknowledgement itself is uncompressed; from here on both directions are.
    if compress && !legacy {
        c.set_compression(threshold);
    }
    c.reader.set_read_timeout(Some(READ_TIMEOUT)).map_err(e)?;
    super::super::flood::reached(super::super::flood::Stage::Configuration);
    // Configuration.
    let payload_transport = Transport::new(shared.payload_local.clone(), Side::Server);
    let mut config_io =
        ConfigIo::new(c, payload_transport.clone(), shared.events.clone()).map_err(e)?;
    let c = &mut config_io;
    let sync_data = shared.sync();
    let sync: &SyncData = &sync_data;
    let send = |c: &mut ConfigIo<'_>, p: cfg::Clientbound| {
        if let cfg::Clientbound::Disconnect(packet) = p {
            c.disconnect(packet.reason);
            return Ok(());
        }
        p.try_encode().and_then(|body| c.send(&body)).map_err(e)
    };
    send(
        c,
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: {
                let mut w = horizon_protocol::buf::Writer::new();
                // MinecraftServer.getServerModName: "vanilla" there; a modded
                // server names itself, and Horizon's says "horizon", as its client does.
                w.string("horizon");
                w.data
            },
        }),
    )?;
    // ServerConfigurationPacketListenerImpl.startConfiguration: links, only
    // when there are any (MinecraftServer.serverLinks is empty elsewhere).
    if !shared.config.server_links.is_empty() {
        send(
            c,
            cfg::Clientbound::ServerLinks(cfg::ServerLinks {
                links: shared.config.server_links.clone(),
            }),
        )?;
    }
    send(
        c,
        cfg::Clientbound::UpdateEnabledFeatures(cfg::UpdateEnabledFeatures {
            features: sync.features.clone(),
        }),
    )?;
    let mut payload_negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
        payload_transport.local.manifest.clone(),
    );
    // This build's name goes first, so a Horizon client can name it if the negotiation fails
    // (crate::build_mismatch). A vanilla client discards it, as it discards the Query.
    send(
        c,
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: crate::build_mismatch::CHANNEL.into(),
            data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
        }),
    )?;
    // Query must precede known packs even for empty installations: a client
    // answers it before its pack reply, so the barrier cannot overtake its Offer.
    send_payload_control(c, horizon_protocol::payload_negotiation::Control::Query)?;
    // Horizon clients announce their list after recognizing our brand, before
    // answering known packs. That reply orders the announcement without a ping.
    let server_mods = horizon_protocol::mod_list::local();
    let mut client_mods = Vec::new();
    let mut datapack_offer = None;
    let core = KnownPack {
        namespace: CORE_PACK.0.into(),
        id: CORE_PACK.1.into(),
        version: CORE_PACK.2.into(),
    };
    send(
        c,
        cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks {
            packs: vec![core.clone()],
        }),
    )?;
    let mut info = ClientInformation::new(10);
    // Empty until the client names itself, as `PlayerRef::client_brand` says.
    let mut brand = String::new();
    let known_pack = loop {
        let (id, payload) = recv_within(c, &mut automatic)?;
        let Some(packet) = receive_configuration(
            c,
            id,
            &payload,
            &payload_transport,
            &mut payload_negotiation,
        )?
        else {
            continue;
        };
        match packet {
            cfg::Serverbound::ClientInformation(i) => info = i,
            cfg::Serverbound::CustomPayload(p) if p.channel == "minecraft:brand" => {
                brand = horizon_protocol::buf::Reader::new(&p.data)
                    .string(32767)
                    .unwrap_or(brand);
                if brand == "horizon" {
                    // The query was already sent before known packs.
                    let _ = payload_negotiation.require_protocol();
                    send(
                        c,
                        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                            channel: horizon_protocol::mod_list::CHANNEL.into(),
                            data: horizon_protocol::mod_list::encode(&server_mods),
                        }),
                    )?;
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == horizon_protocol::mod_list::CHANNEL =>
            {
                match horizon_protocol::mod_list::decode(&p.data) {
                    Ok(list) => client_mods = list,
                    Err(error) => {
                        let text = mod_list_unreadable(&error);
                        let reason = super::super::data::component_nbt(&text.component());
                        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
                        lost(
                            shared,
                            &format!("{name} ({})", uuid_string(uuid)),
                            &text.plain(),
                        );
                        return Ok(None);
                    }
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == horizon_protocol::mod_list::VANILLA_CHANNEL =>
            {
                // Vanilla's diagnostic mirror: decoded and logged, never a
                // gate. A malformed send is logged and ignored so the join
                // continues; the horizon channel above stays authoritative.
                match horizon_protocol::mod_list::decode_vanilla(&p.data) {
                    Ok(entries) if !entries.is_empty() => {
                        if let Some(log) = &shared.config.log {
                            let line = format!(
                                "{name} sent minecraft:mod_list with {} entries: {}",
                                entries.len(),
                                vanilla_mod_list_summary(&entries)
                            );
                            (log.write)("Server thread", "INFO", &line);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if let Some(log) = &shared.config.log {
                            let line =
                                format!("{name} sent an unreadable minecraft:mod_list ({error})");
                            (log.write)("Server thread", "WARN", &line);
                        }
                    }
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == crate::datapack_net::OFFER_CHANNEL =>
            {
                datapack_offer = Some(p.data);
            }
            cfg::Serverbound::SelectKnownPacks(p) => {
                // A Horizon client that never answered predates the negotiation.
                if let Err(error) = payload_negotiation.finish_without_offer() {
                    return Err(negotiation_disconnect(c, &payload_negotiation, error));
                }
                if payload_transport.epoch().is_none()
                    && let Err(error) = payload_transport.accept_negotiated(
                        payload_negotiation.accepted().unwrap_or_default(),
                        payload_negotiation.peer_negotiated(),
                    )
                {
                    return Err(payload_disconnect(c, error));
                }
                break p.packs == vec![core.clone()];
            }
            cfg::Serverbound::CookieResponse(_) => {
                return refuse_cookie_in_configuration(c, shared, user);
            }
            _ => {}
        }
    };
    // An older client's packet ids are translated, not yet what is inside them (#10404): the registry data,
    // tags and play packets would reach it in 26.3's ids and layouts, so it is turned away before them.
    if let Some(version) = c.older_client().filter(|v| !v.is_pinned_layout())
        && !shared.config.older_clients_play
    {
        let text = super::super::OLDER_CLIENTS_UNFINISHED;
        let reason = horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text));
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        if let Some(log) = &shared.config.log {
            let line = format!(
                "Disconnecting {name}: its client is on protocol {} ({text})",
                version.protocol()
            );
            (log.write)("Server thread", "INFO", &line);
        }
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), text);
        return Ok(None);
    }
    // A Horizon client hears that this server runs its mods' quiet commands
    // (horizon_protocol::quiet); a vanilla one is told nothing.
    if brand == "horizon" {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: horizon_protocol::quiet::CHANNEL.into(),
                data: Vec::new(),
            }),
        )?;
        // Advertise private custom-book synchronization independently of mod registration.
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: horizon_protocol::custom_book::CHANNEL.into(),
                data: horizon_protocol::custom_book::CAPABILITY.to_vec(),
            }),
        )?;
        c.ask_viewed_levels().map_err(e)?;
        c.ask_menu_extra_rev().map_err(e)?;
        if !c.is_memory()
            && let Some(world) = shared.chunk_refs.world(uuid)
        {
            c.ask_chunk_ref(world).map_err(e)?;
        }
    }
    // And how far it samples far terrain for it (crate::lod_net).
    if brand == "horizon" && shared.config.lod_distance > 0 {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::lod_net::CHANNEL.into(),
                data: crate::lod_net::Offer::new(shared.config.lod_distance).encode(),
            }),
        )?;
    }
    let difference = horizon_protocol::mod_list::compare(&server_mods, &client_mods);
    if !difference.is_empty() {
        let text = mod_mismatch(&difference);
        let reason = super::super::data::component_nbt(&text.component());
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        lost(
            shared,
            &format!("{name} ({})", uuid_string(uuid)),
            &text.plain(),
        );
        return Ok(None);
    }
    // Custom component, statistic and potion IDs need Horizon's registry check.
    // Operators may require Horizon clients without either extension.
    if brand != "horizon"
        && (shared.config.horizon_clients_only
            // A mod registered items, blocks, effects or other content.
            || sync.content_identity.is_some()
            || crate::content_identity::requires_horizon())
    {
        let text = if shared.config.horizon_clients_only {
            super::super::HORIZON_CLIENTS_ONLY_REASON
        } else {
            crate::content_identity::NEEDS_HORIZON
        };
        let reason = horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text));
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        if let Some(log) = &shared.config.log {
            let line =
                format!("Disconnecting {name}: its client is \"{brand}\", not Horizon ({text})");
            (log.write)("Server thread", "INFO", &line);
        }
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), text);
        return Ok(None);
    }
    if brand == "horizon"
        && let Some(hash) = sync.content_identity
    {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::content_identity::CHANNEL.into(),
                data: hash.to_vec(),
            }),
        )?;
        send(c, cfg::Clientbound::Ping(cfg::Ping { id: 0 }))?;
        let mut content_match = false;
        loop {
            let (id, payload) = recv_within(c, &mut automatic)?;
            let Some(packet) = receive_configuration(
                c,
                id,
                &payload,
                &payload_transport,
                &mut payload_negotiation,
            )?
            else {
                continue;
            };
            match packet {
                cfg::Serverbound::CustomPayload(p)
                    if p.channel == crate::content_identity::CHANNEL =>
                {
                    content_match = crate::content_identity::decode_payload(&p.data)
                        .map_err(|error| error.to_string())?
                        == Some(hash);
                }
                cfg::Serverbound::Pong(p) if p.id == 0 => break,
                cfg::Serverbound::ClientInformation(i) => info = i,
                cfg::Serverbound::CookieResponse(_) => {
                    return refuse_cookie_in_configuration(c, shared, user);
                }
                cfg::Serverbound::SelectKnownPacks(_) => return Err(UNEXPECTED_TASK.into()),
                _ => {}
            }
        }
        if !content_match {
            let reason = horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(
                crate::content_identity::MISMATCH,
            ));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(
                shared,
                &format!("{name} ({})", uuid_string(uuid)),
                crate::content_identity::MISMATCH,
            );
            return Ok(None);
        }
    }
    // The mods' datapack registries this client has, or the reason it cannot play (arismoko/horizon#811).
    match crate::datapack_net::server_step(brand == "horizon", datapack_offer.as_deref()) {
        crate::datapack_net::Step::Nothing => {}
        crate::datapack_net::Step::Send(data) => {
            for data in crate::datapack_net::chunks(&data)? {
                send(
                    c,
                    cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::datapack_net::CHANNEL.into(),
                        data,
                    }),
                )?;
            }
        }
        crate::datapack_net::Step::Refuse(text) => {
            let reason =
                horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    }
    let mut data_map_generation = 0;
    match crate::data_maps_net::server_step(brand == "horizon") {
        crate::data_maps_net::Step::Nothing => {}
        crate::data_maps_net::Step::Send(data) => {
            data_map_generation = data.generation;
            for data in crate::data_maps_net::chunks(&data.bytes)? {
                send(
                    c,
                    cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::data_maps_net::CHANNEL.into(),
                        data,
                    }),
                )?;
            }
        }
        crate::data_maps_net::Step::Refuse(text) => {
            let reason =
                horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    }
    for packet in sync.registry_packets(known_pack, &shared.config.levels) {
        send(c, cfg::Clientbound::RegistryData(packet))?;
    }
    send(c, cfg::Clientbound::UpdateTags(sync.tags.clone()))?;
    // addOptionalTasks: the code of conduct task comes first.
    // A client before 1.21.9 has no such packet (its session drops it) and could never answer: it is skipped.
    // Behind a proxy that translates, the session that drops it is the proxy's.
    if let Some(text) =
        super::super::code_of_conduct::pick(&shared.config.code_of_conducts, &info.language)
        && c.older_client().or(behind_proxy).is_none_or(|version| {
            version
                .clientbound_id_down(
                    horizon_protocol::State::Configuration,
                    horizon_protocol::ids::configuration::clientbound::CODE_OF_CONDUCT,
                )
                .is_some()
        })
    {
        // The player's own time: the prompt's limit holds, not the automatic steps'.
        watch.pause(Some(limits.prompt));
        accept_code_of_conduct(
            c,
            text,
            &mut info,
            &payload_transport,
            &mut payload_negotiation,
            limits.prompt,
        )?;
        watch.resume();
    }
    let rejected = match &shared.config.resource_pack {
        Some(pack) => {
            // The answer, then the download and load: the reads hold each stage to its own
            // limit, the watch the offer to both.
            watch.pause(Some(limits.prompt + limits.pack_load));
            let rejected = offer_pack(
                c,
                pack,
                &mut info,
                &payload_transport,
                &mut payload_negotiation,
                limits,
            )?;
            watch.resume();
            rejected
        }
        None => None,
    };
    if let Some(rejected) = rejected {
        let (reason, text) = pack_rejected(shared, name, rejected);
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
        return Ok(None);
    }
    // The server's own work holds no deadline.
    watch.pause(None);
    let ended = (payload_transport.epoch()).is_some_and(|epoch| !epoch.wait_main());
    watch.resume();
    if ended {
        return Err("configuration payload epoch ended".into());
    }
    send(c, cfg::Clientbound::FinishConfiguration(Empty))?;
    loop {
        let (id, payload) = recv_within(c, &mut automatic)?;
        let Some(packet) = receive_configuration(
            c,
            id,
            &payload,
            &payload_transport,
            &mut payload_negotiation,
        )?
        else {
            continue;
        };
        match packet {
            cfg::Serverbound::FinishConfiguration(_) => break,
            cfg::Serverbound::ClientInformation(i) => info = i,
            cfg::Serverbound::CookieResponse(_) => {
                return refuse_cookie_in_configuration(c, shared, user);
            }
            cfg::Serverbound::SelectKnownPacks(_) => return Err(UNEXPECTED_TASK.into()),
            _ => {}
        }
    }
    payload_transport.finish_configuration()?;
    let channels = std::mem::take(&mut c.channels);
    c.finish()?;
    let hidden_cauldron_kind = if brand == "horizon" && sync.content_identity.is_some() {
        None // the identity challenge had to pass before configuration could finish
    } else {
        use crate::block_entity_types::{WATER_CAULDRON, type_for};
        type_for(WATER_CAULDRON).and_then(|kind| sync.id("minecraft:block_entity_type", kind))
    };
    Ok(Some(Parts {
        channels,
        payload_transport,
        hidden_cauldron_kind,
        uuid,
        name: name.to_owned(),
        properties,
        info,
        brand,
        client_build: c.client_build.take(),
        behind_proxy,
        datapack_offer,
        data_map_generation,
    }))
}

/// The login acknowledgment, its wait taken from `left` as [`recv_within`] takes it: the reader's
/// deadline ends the wait however slowly the frame's bytes come. A plain read timeout would
/// restart with every byte while the login holds its place.
pub(super) fn recv_acknowledgment(
    c: &mut Connection,
    left: &mut Duration,
) -> Result<(i32, Vec<u8>), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    if c.is_memory() {
        return c.recv().map_err(e);
    }
    if left.is_zero() {
        return Err(e(horizon_protocol::Error::timed_out()));
    }
    let start = Instant::now();
    c.reader
        .set_deadline(Some(start + *left), LOGIN_TIMEOUT)
        .map_err(e)?;
    let packet = c.recv();
    *left = left.saturating_sub(start.elapsed());
    let cleared = c.reader.set_deadline(None, LOGIN_TIMEOUT).map_err(e);
    let packet = packet.map_err(e)?;
    cleared?;
    Ok(packet)
}

/// The next packet of a configuration step the client completes by itself, its wait taken from
/// `left`, what is left of [`CONFIGURATION_LIMIT`]: the reader's deadline ends the wait then,
/// however slowly the frame's bytes come. The integrated server's own player, over memory, has no
/// limit.
pub(super) fn recv_within(
    c: &mut ConfigIo<'_>,
    left: &mut Duration,
) -> Result<(i32, Vec<u8>), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    if c.is_memory() {
        return c.recv().map_err(e);
    }
    // Ended as a read timeout, so the flood report counts it as a configuration timeout.
    if left.is_zero() {
        return Err(e(horizon_protocol::Error::timed_out()));
    }
    let start = Instant::now();
    c.reader
        .set_deadline(Some(start + *left), READ_TIMEOUT)
        .map_err(e)?;
    let packet = c.recv();
    *left = left.saturating_sub(start.elapsed());
    let cleared = c.reader.set_deadline(None, READ_TIMEOUT).map_err(e);
    let packet = packet.map_err(e)?;
    cleared?;
    Ok(packet)
}

/// ServerboundResourcePackPacket.Action.DECLINED.
pub(super) const PACK_DECLINED: i32 = 1;

pub(super) fn mod_mismatch(
    difference: &horizon_protocol::mod_list::Difference,
) -> crate::text::Text {
    use crate::lang::Language;
    // Vanilla has no Horizon keys. Keep English fallbacks on the wire, while a
    // Horizon client resolves each component in its own selected language.
    let english = Language::load(&[], crate::lang::DEFAULT);
    let translated = |key: &str, args: &[Text]| {
        Text::translate_with_fallback(key, english.get(key).unwrap(), args)
    };
    let mut text = translated("horizon.mods.mismatch", &[]);
    for (key, names) in [
        ("horizon.mods.missing", &difference.missing),
        ("horizon.mods.extra", &difference.extra),
    ] {
        if !names.is_empty() {
            text = text
                .append("\n")
                .append(translated(key, &[Text::literal(names.join("\n"))]));
        }
    }
    for changed in &difference.changed {
        text = text.append("\n").append(translated(
            "horizon.mods.version",
            &[
                Text::literal(&changed.id),
                Text::literal(&changed.server),
                Text::literal(&changed.client),
            ],
        ));
    }
    text
}

/// A bounded flattening of a vanilla mod list for the server log, in
/// `ClientDebugInfo.print`'s spirit: the first entries with their properties,
/// then how many more there were. A client can send 8192 entries of 32
/// properties, and the log line stays a line.
pub(super) fn vanilla_mod_list_summary(
    entries: &[horizon_protocol::mod_list::VanillaEntry],
) -> String {
    let mut shown = String::new();
    for entry in entries.iter().take(8) {
        if !shown.is_empty() {
            shown.push_str(", ");
        }
        shown.push_str(&escape_log_field(&entry.id));
        if !entry.properties.is_empty() {
            let properties: Vec<String> = entry
                .properties
                .iter()
                .take(4)
                .map(|(key, value)| {
                    format!("{}={}", escape_log_field(key), escape_log_field(value))
                })
                .collect();
            shown.push_str(&format!("{{{}}}", properties.join(",")));
            if entry.properties.len() > 4 {
                shown.push_str(",…");
            }
        }
    }
    if entries.len() > 8 {
        shown.push_str(&format!(", +{} more", entries.len() - 8));
    }
    shown
}

pub(super) fn escape_log_field(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_control() {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

/// A mod list that breaks a cap is refused whole, never compared in part or
/// read as empty: like a mismatch, the reason reaches the client as a
/// configuration disconnect naming the decode error, and the join never
/// reaches play.
pub(super) fn mod_list_unreadable(error: &horizon_protocol::Error) -> crate::text::Text {
    use crate::lang::Language;
    let english = Language::load(&[], crate::lang::DEFAULT);
    Text::translate_with_fallback(
        "horizon.mods.unreadable",
        english.get("horizon.mods.unreadable").unwrap(),
        &[Text::literal(error.to_string())],
    )
}

/// ServerCommonPacketListenerImpl.handleResourcePackResponse: a player who
/// declined the required pack is disconnected. The reason and its text.
pub(super) fn pack_rejected(
    shared: &Shared,
    name: &str,
    pack: u128,
) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("multiplayer.requiredTexturePrompt.disconnect", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line = format!(
        "Disconnecting {name} due to resource pack {} rejection",
        uuid_string(pack)
    );
    (log.write)("Server thread", "INFO", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// RateKickingConnection: a player whose packets a second passed rate-limit
/// is disconnected ("disconnect.exceeded_packet_rate") with a WARN, as
/// vanilla's kick logs it.
/// The kick for a client whose packets wait past [`Undrained`]'s caps: the same message as the
/// hub's own inbox check, and a line in the log.
pub(super) fn undrained_exceeded(shared: &Shared, name: &str) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("disconnect.exceeded_packet_rate", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line =
        format!("{name} sent more packets than the server handles before its tick took them");
    (log.write)("Server thread", "WARN", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// A Horizon client that asked for far terrain past its limits, or in a form it never
/// sends (`lod_net::STRIKES`): the disconnect the tick used to give (`invalid_packet`).
pub(super) fn far_terrain_exceeded(
    shared: &Shared,
    name: &str,
) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("multiplayer.disconnect.invalid_packet", &[]);
    let Some(log) = &shared.config.log else {
        // No log (`NetConfig::lan`'s default): no line to write, but the
        // kick event's reason still gets `Hub::english`'s fallback text,
        // as the old `Hub::kick` path gave it, not an empty string.
        return (
            reason.clone(),
            horizon_protocol::text::plain(&reason, &Default::default()),
        );
    };
    let line = format!("{name} broke the far terrain limits");
    (log.write)("Server thread", "WARN", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

pub(super) fn rate_exceeded(shared: &Shared, average: f32) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("disconnect.exceeded_packet_rate", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line = format!(
        "Player exceeded rate-limit (sent {} packets per second)",
        horizon_core::java_number::float_to_string(average)
    );
    (log.write)("Server thread", "WARN", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// ServerResourcePackConfigurationTask: offer the server's pack, then wait
/// for the client's final answer (`Action.isTerminal`: anything but
/// ACCEPTED or DOWNLOADED). The player may take a while to answer the
/// prompt, so the connection is kept alive meanwhile, as
/// ServerConfigurationPacketListenerImpl.tick does. The id of a required
/// pack the client declined, which disconnects it.
pub(super) fn offer_pack(
    c: &mut ConfigIo<'_>,
    pack: &crate::server::properties::ResourcePackInfo,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    limits: ConfigurationLimits,
) -> Result<Option<u128>, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let push = cfg::ResourcePackPush {
        id: pack.id,
        url: pack.url.clone(),
        hash: pack.hash.clone(),
        required: pack.required,
        prompt: pack.prompt.as_ref().map(component_tag),
    };
    c.send(&cfg::Clientbound::ResourcePackPush(push).encode())
        .map_err(e)?;
    // The player's answer within the prompt's limit: a final one (declined, failed, loaded), or
    // the client's first progress (accepted, downloaded).
    let answer = wait_alive(
        c,
        transport,
        negotiation,
        limits.prompt,
        |packet| match packet {
            Ok(cfg::Serverbound::ResourcePack(r)) if matches!(r.action, 3 | 4) => Some(Ok(None)),
            Ok(cfg::Serverbound::ResourcePack(r)) => Some(Ok(Some(r))),
            Ok(cfg::Serverbound::ClientInformation(i)) => {
                *info = i;
                None
            }
            Ok(_) => None,
            Err(err) => Some(Err(err)),
        },
    )?;
    // Then the download and load, within their own limit from that first report: a later
    // progress report doesn't renew it.
    let last = match answer {
        Some(last) => last,
        None => wait_alive(
            c,
            transport,
            negotiation,
            limits.pack_load,
            |packet| match packet {
                Ok(cfg::Serverbound::ResourcePack(r)) if !matches!(r.action, 3 | 4) => Some(Ok(r)),
                Ok(cfg::Serverbound::ClientInformation(i)) => {
                    *info = i;
                    None
                }
                Ok(_) => None,
                Err(err) => Some(Err(err)),
            },
        )?,
    };
    let rejected = last.action == PACK_DECLINED && pack.required;
    Ok(rejected.then_some(last.id))
}

/// ServerCodeOfConductConfigurationTask: send the text, then wait for
/// ServerboundAcceptCodeOfConductPacket (`handleAcceptCodeOfConduct`),
/// keeping the connection alive while the player reads. Finishing the
/// configuration first is `finishCurrentTask` of the wrong task type, an
/// error that drops the connection.
pub(in crate::lan) fn accept_code_of_conduct(
    c: &mut ConfigIo<'_>,
    text: &str,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    limit: Duration,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    c.send(&cfg::Clientbound::CodeOfConduct(cfg::CodeOfConduct { text: text.into() }).encode())
        .map_err(e)?;
    wait_alive(c, transport, negotiation, limit, |packet| match packet {
        Ok(cfg::Serverbound::AcceptCodeOfConduct(_)) => Some(Ok(())),
        Ok(cfg::Serverbound::FinishConfiguration(_)) => Some(Err(UNEXPECTED_TASK.to_owned())),
        Ok(cfg::Serverbound::ClientInformation(i)) => {
            *info = i;
            None
        }
        Ok(_) => None,
        Err(err) => Some(Err(err)),
    })
}

/// Read configuration packets until `answer` has a result, sending a
/// keep-alive every `KEEP_ALIVE_EVERY` meanwhile
/// (ServerConfigurationPacketListenerImpl.tick), for at most `limit` over the
/// network: the reader's deadline ends a wait the player never answers.
/// ServerConfigurationPacketListenerImpl.finishCurrentTask of a task that is not the current one
/// throws, an error that drops the connection.
pub(super) const UNEXPECTED_TASK: &str = "Unexpected configuration task";

/// handleSelectKnownPacks after the known packs were answered: its `finishCurrentTask` is of a
/// finished task. Dropping the connection also stops a client sending lists only to be decoded.
pub(super) fn known_packs_answered(
    packet: Result<cfg::Serverbound, String>,
) -> Result<cfg::Serverbound, String> {
    match packet {
        Ok(cfg::Serverbound::SelectKnownPacks(_)) => Err(UNEXPECTED_TASK.to_owned()),
        packet => packet,
    }
}

pub(super) fn wait_alive<T>(
    c: &mut ConfigIo<'_>,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    limit: Duration,
    answer: impl FnMut(Result<cfg::Serverbound, String>) -> Option<Result<T, String>>,
) -> Result<T, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    if c.is_memory() {
        return wait_alive_unbounded(c, transport, negotiation, answer);
    }
    c.reader
        .set_deadline(Some(Instant::now() + limit), READ_TIMEOUT)
        .map_err(e)?;
    let result = wait_alive_unbounded(c, transport, negotiation, answer);
    let cleared = c.reader.set_deadline(None, READ_TIMEOUT).map_err(e);
    let result = result?;
    cleared?;
    Ok(result)
}

/// [`wait_alive`]'s reads, with whatever deadline the reader has.
pub(super) fn wait_alive_unbounded<T>(
    c: &mut ConfigIo<'_>,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    mut answer: impl FnMut(Result<cfg::Serverbound, String>) -> Option<Result<T, String>>,
) -> Result<T, String> {
    if let Some(sender) = c.sender.clone() {
        return std::thread::scope(|scope| {
            let (stop, stopped) = channel::<()>();
            scope.spawn(move || {
                let start = Instant::now();
                while stopped.recv_timeout(KEEP_ALIVE_EVERY) == Err(RecvTimeoutError::Timeout) {
                    let id = i64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    if sender
                        .send_packet(&cfg::Clientbound::KeepAlive(cfg::KeepAlive { id }).encode())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let result = loop {
                let (id, payload) = match c.recv() {
                    Ok(packet) => packet,
                    Err(e) => break Err(e.to_string()),
                };
                let packet = match receive_configuration(c, id, &payload, transport, negotiation) {
                    Ok(Some(packet)) => Ok(packet),
                    Ok(None) => continue,
                    Err(e) => Err(e),
                };
                if let Some(result) = answer(known_packs_answered(packet)) {
                    break result;
                }
            };
            drop(stop);
            result
        });
    }
    // The engine's channels and client build live on ConfigIo, which the wait below borrows as a
    // plain connection.
    let mut channels = std::mem::take(&mut c.channels);
    let mut client_build = c.client_build.take();
    let result = {
        let connection = &mut **c;
        let writer = Mutex::new(&mut connection.writer);
        let mut sink = LockedConfigSink {
            writer: &writer,
            channels: &mut channels,
            client_build: &mut client_build,
        };
        std::thread::scope(|scope| {
            let (stop, stopped) = channel::<()>();
            let keep_writer = &writer;
            scope.spawn(move || {
                let start = Instant::now();
                while stopped.recv_timeout(KEEP_ALIVE_EVERY) == Err(RecvTimeoutError::Timeout) {
                    let id = i64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    let keep_alive = cfg::Clientbound::KeepAlive(cfg::KeepAlive { id });
                    if keep_writer
                        .lock()
                        .unwrap()
                        .send(&keep_alive.encode())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let result = loop {
                let (id, payload) = match connection.reader.recv() {
                    Ok(packet) => packet,
                    Err(err) => break Err(err.to_string()),
                };
                let packet =
                    match receive_configuration(&mut sink, id, &payload, transport, negotiation) {
                        Ok(Some(packet)) => Ok(packet),
                        Ok(None) => continue,
                        Err(e) => Err(e),
                    };
                if let Some(result) = answer(known_packs_answered(packet)) {
                    break result;
                }
            };
            drop(stop);
            result
        })
    };
    c.channels = channels;
    c.client_build = client_build;
    result
}
