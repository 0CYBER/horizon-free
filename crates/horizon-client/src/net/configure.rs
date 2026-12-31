//! Configuration phase: registries, tags, known packs, and Horizon protocol negotiation.
use super::*;

/// The configuration phase: registries, tags and known packs until the
/// server finishes it (ClientConfigurationPacketListenerImpl).
pub(super) fn configure(
    reader: &mut ConnReader,
    writer: &Arc<Mutex<Option<QueuedWriter>>>,
    configuring: &Arc<AtomicBool>,
    lang: &Language,
    send: &ingress::Producer<Event>,
    cookies: &Cookies,
    resources: &ItemData,
    payloads: &Arc<crate::raw_payloads::Transport>,
    // The connection's first configuration, not a reconfiguration from play.
    initial: bool,
) -> Result<Dynamic, Reason> {
    let mut registries = Dynamic::default();
    let mut content_verified = false;
    let mut announced_mods = false;
    let mut reset_chat = false;
    payloads.begin_configuration();
    crate::chunk_ref_net::close();
    let mut negotiation =
        horizon_protocol::payload_negotiation::Negotiation::new(payloads.local.manifest.clone());
    crate::datapack_net::clear_received();
    let mut data_maps = crate::data_maps_net::Assembly::default();
    let reply = |p: cfg::Serverbound| -> Result<(), Reason> {
        match writer.lock().unwrap().as_mut() {
            Some(w) => p
                .try_encode_with_payload_codecs(&payloads.local.codecs)
                .and_then(|body| w.send(&body))
                .map_err(|e| connection_lost(e, lang)),
            None => Err(Reason::plain("Disconnected")),
        }
    };
    // The server's build, once it names it (crate::build_mismatch), and whether this end
    // named its own: both only in the first configuration.
    let mut server_build = None::<String>;
    let mut build_sent = !initial;
    // A message on horizon:payloads, after this build's name the first time.
    let send_control = |control: horizon_protocol::payload_negotiation::Control,
                        build_sent: &mut bool|
     -> Result<(), Reason> {
        if !std::mem::replace(build_sent, true) {
            reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: crate::build_mismatch::CHANNEL.into(),
                data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
            }))?;
        }
        reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: horizon_protocol::payload_negotiation::CHANNEL.into(),
            data: control
                .encode()
                .map_err(|error| Reason::plain(error.to_string()))?,
        }))
    };
    // A failed negotiation names the missing mod, or both builds when they differ.
    let refused = |error: horizon_protocol::payload_negotiation::Error,
                   negotiation: &horizon_protocol::payload_negotiation::Negotiation,
                   server_build: &Option<String>| {
        negotiation_refused(initial, server_build.as_deref(), negotiation, &error)
    };
    // Wait for the server to initiate negotiation (either via a Query on horizon:payloads
    // or by identifying itself as Horizon via minecraft:brand) so vanilla servers receive
    // no unsolicited extension traffic.
    loop {
        let (id, payload) = reader.recv().map_err(|e| connection_lost(e, lang))?;
        match cfg::Clientbound::decode_with_payload_codecs(id, &payload, &payloads.local.codecs)
            .map_err(|e| connection_lost(e, lang))?
        {
            cfg::Clientbound::KeepAlive(k) => reply(cfg::Serverbound::KeepAlive(k))?,
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::build_mismatch::CHANNEL => {
                server_build = crate::build_mismatch::decode(&p.data);
            }
            cfg::Clientbound::CustomPayload(p)
                if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
            {
                let control = horizon_protocol::payload_negotiation::Control::decode(&p.data)
                    .map_err(|error| refused(error, &negotiation, &server_build))?;
                if let Some(control) = negotiation
                    .receive(control)
                    .map_err(|error| refused(error, &negotiation, &server_build))?
                {
                    send_control(control, &mut build_sent)?;
                }
                if let Some(accepted) = negotiation.accepted() {
                    payloads.accept(accepted).map_err(Reason::plain)?;
                }
            }
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::content_identity::CHANNEL => {
                let hash =
                    crate::content_identity::identity(resources.root(), resources.defaults())
                        .map_err(|_| {
                            Reason::plain(crate::content_identity::MISMATCH.to_string())
                        })?;
                content_verified = crate::content_identity::decode_payload(&p.data)
                    .map_err(|error| Reason::plain(error.to_string()))?
                    == Some(hash);
                reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: crate::content_identity::CHANNEL.into(),
                    data: hash.to_vec(),
                }))?;
            }
            cfg::Clientbound::CustomPayload(p) if crate::chunk_ref_net::asked(&p) => {
                if let Some(answer) =
                    crate::chunk_ref_net::answer(&p.data).map_err(Reason::plain)?
                {
                    reply(answer)?;
                }
            }
            cfg::Clientbound::CustomPayload(p) if crate::viewed_levels_net::asked(&p) => {
                reply(crate::viewed_levels_net::answer(&p.data).map_err(Reason::plain)?)?
            }
            cfg::Clientbound::CustomPayload(p) if crate::menu_extra_net::asked(&p) => {
                reply(crate::menu_extra_net::answer(&p.data).map_err(Reason::plain)?)?;
                registries.menu_extra_revision =
                    horizon_protocol::menu_extra::negotiated_revision(&p.data)
                        .map_err(|error| Reason::plain(error.to_string()))?;
            }
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::datapack_net::CHANNEL => {
                crate::datapack_net::accept_chunk(&p.data).map_err(Reason::plain)?;
            }
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::data_maps_net::CHANNEL => {
                if let Some(bytes) = data_maps.push(&p.data).map_err(Reason::plain)? {
                    deliver(send, lang, Event::DataMaps(bytes))?;
                }
            }
            cfg::Clientbound::CustomPayload(p) => {
                let endpoint = crate::raw_payloads::Endpoint::client(
                    writer.clone(),
                    configuring.clone(),
                    payloads.clone(),
                    send.clone(),
                );
                let Some(p) = receive_application(
                    &endpoint,
                    horizon_protocol::payload_negotiation::Phase::Configuration,
                    p,
                    send,
                    None,
                )?
                else {
                    continue;
                };
                // Horizon servers use the client brand to negotiate their extensions.
                // Announce those only after the server identifies itself as Horizon.
                // Velocity appends " (Velocity)" to the brand the server announced.
                if p.channel == "minecraft:brand"
                    && horizon_protocol::buf::Reader::new(&p.data)
                        .string(32767)
                        .is_ok_and(|brand| horizon_server_brand(&brand))
                {
                    if let Some(control) = negotiation.require_protocol() {
                        send_control(control, &mut build_sent)?;
                    }
                    let mut w = horizon_protocol::buf::Writer::new();
                    w.string("horizon");
                    reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: "minecraft:brand".into(),
                        data: w.data,
                    }))?;
                    announced_mods = true;
                    // Announce before replying to known packs, even when the
                    // server has no mods. Never disclose this to vanilla servers.
                    reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: horizon_protocol::mod_list::CHANNEL.into(),
                        data: horizon_protocol::mod_list::encode(
                            &horizon_protocol::mod_list::local(),
                        ),
                    }))?;
                    // And the mods' datapack registries it has (arismoko/horizon#811).
                    if let Some(data) = crate::datapack_net::offer() {
                        reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                            channel: crate::datapack_net::OFFER_CHANNEL.into(),
                            data,
                        }))?;
                    }
                }
                if announced_mods && p.channel == horizon_protocol::mod_list::CHANNEL {
                    use horizon_protocol::mod_list;
                    registries.matching_mods = mod_list::decode(&p.data)
                        .is_ok_and(|mods| mod_list::compare(&mods, &mod_list::local()).is_empty());
                }
                receive_brand(&p, send);
            }
            cfg::Clientbound::Ping(p) => reply(cfg::Serverbound::Pong(p))?,
            cfg::Clientbound::SelectKnownPacks(p) => {
                reply(cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks {
                    packs: select_known_packs(p.packs),
                }))?
            }
            cfg::Clientbound::UpdateEnabledFeatures(p) => {
                let _ = send.send(Event::Features(p.features));
            }
            cfg::Clientbound::RegistryData(mut r) => {
                fill_known_entries(&mut r, resources.root());
                type_attribute_values(&mut r);
                registries
                    .try_add(r)
                    .map_err(|detail| Reason::peer_limit(lang, detail))?;
            }
            cfg::Clientbound::UpdateTags(t) => registries.add_tags(&t),
            // handleResetChat drops the previous Play listener's saved chat.
            cfg::Clientbound::ResetChat(_) => reset_chat = !initial,
            cfg::Clientbound::CodeOfConduct(c) => {
                let _ = send.send(Event::CodeOfConduct(c.text));
            }
            // The game answers: it may prompt the player first.
            cfg::Clientbound::ResourcePackPush(p) => {
                let _ = send.send(Event::PackPush(p));
            }
            cfg::Clientbound::ResourcePackPop(p) => {
                let _ = send.send(Event::PackPop(p.id));
            }
            // The game shows it; the answer goes back from there.
            cfg::Clientbound::ShowDialog(d) => {
                let _ = send.send(Event::ShowDialog(d.dialog));
            }
            cfg::Clientbound::ClearDialog(_) => {
                let _ = send.send(Event::ClearDialog);
            }
            cfg::Clientbound::CookieRequest(q) => {
                let payload = cookies.lock().unwrap().get(&q.key).cloned();
                reply(cfg::Serverbound::CookieResponse(cfg::CookieResponse {
                    key: q.key,
                    payload,
                }))?
            }
            cfg::Clientbound::StoreCookie(p) => {
                store_cookie(cookies, p.key, p.payload)
                    .map_err(|detail| Reason::peer_limit(lang, detail))?;
            }
            cfg::Clientbound::ServerLinks(p) => {
                let _ = send.send(Event::ServerLinks(p.links));
            }
            cfg::Clientbound::Transfer(p) => {
                let _ = send.send(Event::Transfer {
                    host: p.host,
                    port: p.port,
                });
                return Err(Reason::keyed("disconnect.transfer", lang));
            }
            cfg::Clientbound::Disconnect(d) => return Err(Reason::tag(&d.reason, lang)),
            cfg::Clientbound::FinishConfiguration(_) => {
                // A Horizon server that never sent on horizon:payloads predates the
                // negotiation: play on with nothing negotiated, as on a vanilla server.
                // Only on the first configuration: a server that goes silent when it
                // reconfigures is refused as before.
                let silent = if initial {
                    negotiation.finish_allowing_silent_peer()
                } else {
                    negotiation.finish_without_offer().map(|()| false)
                }
                .map_err(|error| refused(error, &negotiation, &server_build))?;
                if silent {
                    log::info!(
                        "The server did not answer horizon:payloads: Horizon's negotiated extensions are off"
                    );
                }
                if payloads.epoch().is_none() {
                    let accepted = negotiation
                        .accepted()
                        .expect("configuration barrier freezes negotiation");
                    if silent {
                        payloads.accept_from_silent_server(accepted)
                    } else {
                        payloads.accept_negotiated(accepted, false)
                    }
                    .map_err(Reason::plain)?;
                }
                crate::datapack_net::finish_transfer().map_err(Reason::plain)?;
                data_maps.finish().map_err(Reason::plain)?;
                registries.custom_components = content_verified;
                // A failed write keeps its exception for the disconnect report.
                let mut lost = None;
                payloads
                    .finish_configuration_with(|| {
                        let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
                        let w = w.as_mut().ok_or_else(|| "Disconnected".to_owned())?;
                        w.transition_protocol(
                            horizon_protocol::payload_negotiation::Phase::Play,
                            &cfg::Serverbound::FinishConfiguration(Empty).encode(),
                        )
                        .map_err(|e| {
                            let reason = connection_lost(e, lang);
                            let text = reason.text.clone();
                            lost = Some(reason);
                            text
                        })?;
                        configuring.store(false, Ordering::Release);
                        Ok(())
                    })
                    .map_err(|text| lost.take().unwrap_or_else(|| Reason::plain(text)))?;
                // Apply the cookie when Play resumes. Waiting for queue space
                // earlier would block keepalives behind Reconfiguring.
                if reset_chat {
                    deliver(send, lang, Event::ResetChat)?;
                }
                // Configuration succeeded: the renderers draw each mob variant
                // with its entry's textures and model.
                if initial || !registries.registries.is_empty() {
                    crate::mobs::pack_variants::install_synced_looks(&registries);
                }
                return Ok(registries);
            }
            _ => {}
        }
    }
}

/// A failed `horizon:payloads` negotiation. A mod one end lacks is named. Else, in the first
/// configuration it names the server's build (`None`: one from before builds were named, so
/// older) and this one, unless they are the same; a reconfiguration keeps the negotiation's own
/// error.
pub(super) fn negotiation_refused(
    initial: bool,
    server_build: Option<&str>,
    negotiation: &horizon_protocol::payload_negotiation::Negotiation,
    error: &horizon_protocol::payload_negotiation::Error,
) -> Reason {
    let detail = error.to_string();
    let mods = mod_api::__private::loaded_mods();
    let text =
        crate::build_mismatch::missing_mod(negotiation, error, false, mods.iter()).or_else(|| {
            let this = crate::build_mismatch::this_build();
            initial
                .then(|| crate::build_mismatch::refusal(server_build, Some(&this), &detail))
                .flatten()
        });
    match text {
        Some(text) => Reason {
            server_component: None,
            text: text.plain(),
            key: Some(crate::build_mismatch::KEY.to_owned()),
            exception: None,
        },
        None => Reason::plain(detail),
    }
}
