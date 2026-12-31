#[test]
fn packed_textures_unpack_to_themselves() {
    let textures = super::Textures {
        skin: Some("https://textures.minecraft.net/texture/skin1".into()),
        slim: true,
        cape: Some("https://textures.minecraft.net/texture/cape2".into()),
        elytra: None,
        signed: false,
    };
    let value = super::pack(&textures);
    let back = super::unpack(&value, super::Signature::Unsigned, &super::TEXTURE_URIS);
    assert_eq!(back, textures);
    // No skin, no cape: nothing to name.
    let none = super::pack(&super::Textures::default());
    assert_eq!(
        super::unpack(&none, super::Signature::Unsigned, &super::TEXTURE_URIS),
        super::Textures::default()
    );
}

#[test]
fn an_invalid_name_is_answered_without_being_cached() {
    let mut resolver = super::Resolver::new();
    let key = super::NameOrId::Name("not a name!".into());
    assert!(matches!(resolver.state(&key), super::Resolve::Done(None)));
    assert!(resolver.entries.is_empty());
}

#[test]
fn the_fetch_cap_answers_pending_without_caching() {
    let mut resolver = super::Resolver::new();
    resolver
        .active
        .store(super::MAX_FETCHES, std::sync::atomic::Ordering::Relaxed);
    let key = super::NameOrId::Id(7);
    assert!(matches!(resolver.state(&key), super::Resolve::Pending));
    assert!(!resolver.entries.contains_key(&key));
    resolver
        .active
        .store(0, std::sync::atomic::Ordering::Relaxed);
}

#[test]
fn the_lookup_budget_answers_pending_without_caching() {
    let mut resolver = super::Resolver::new();
    resolver.lookups = 0;
    resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let key = super::NameOrId::Id(7);
    assert!(matches!(resolver.state(&key), super::Resolve::Pending));
    assert!(!resolver.entries.contains_key(&key));
}

#[test]
fn new_lookups_are_paced_per_minute() {
    let mut resolver = super::Resolver::new();
    resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(60);
    for _ in 0..super::LOOKUPS_PER_MINUTE {
        assert!(resolver.take_lookup_budget());
    }
    assert!(!resolver.take_lookup_budget());
    resolver.last_lookup_refill = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(2))
        .expect("the process has run for two seconds");
    assert!(resolver.take_lookup_budget());
    assert!(resolver.take_lookup_budget());
    assert!(!resolver.take_lookup_budget());
}

#[test]
fn an_idle_period_refills_the_budget_once() {
    let mut resolver = super::Resolver::new();
    resolver.lookups = 0;
    let before = resolver.last_lookup_refill;
    resolver.refill_lookup_budget(std::time::Duration::from_secs(3600));
    assert_eq!(resolver.lookups, super::LOOKUPS_PER_MINUTE);
    assert_eq!(
        resolver.last_lookup_refill.duration_since(before),
        std::time::Duration::from_secs(3600),
        "the whole idle period is consumed, not just the minute the budget caps at"
    );
    for _ in 0..super::LOOKUPS_PER_MINUTE {
        assert!(resolver.take_lookup_budget());
    }
    assert!(!resolver.take_lookup_budget());
}

#[test]
fn a_game_lookup_keeps_a_fetch_slot_and_skips_the_mod_budget() {
    let mut resolver = super::Resolver::new();
    resolver
        .active
        .store(super::MOD_FETCHES, std::sync::atomic::Ordering::Relaxed);
    resolver.lookups = 0;
    resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(1);
    assert!(
        !resolver.may_start_fetch(true),
        "mods leave the last fetch slot to the game"
    );
    assert!(
        resolver.may_start_fetch(false),
        "the game skips the mod budget and may use the last slot"
    );
    resolver
        .active
        .store(super::MAX_FETCHES, std::sync::atomic::Ordering::Relaxed);
    assert!(!resolver.may_start_fetch(false));
}

#[test]
fn head_profile_cache_matches_uncached_and_is_bounded() {
    use base64::Engine;
    let mut cache = super::HeadProfiles::default();
    for (url, slim) in [
        ("https://textures.minecraft.net/texture/abc", false),
        ("https://textures.minecraft.net/texture/abc", true),
        ("https://evil.example/texture/abc", false),
    ] {
        let payload = serde_json::json!({"textures": {
            "SKIN": {"url": url, "metadata": {"model": if slim { "slim" } else { "classic" }}},
            "CAPE": {"url": "http://textures.minecraft.net/texture/cape"}
        }});
        let value = base64::engine::general_purpose::STANDARD.encode(payload.to_string());
        for signed in [false, true] {
            let mut property = serde_json::json!({"name": "textures", "value": value});
            if signed {
                property["signature"] = serde_json::Value::Null;
            }
            let profile = serde_json::json!({"properties": [property]});
            let parsed = cache.get(&profile);
            assert_eq!(*parsed, super::prepare_head(&profile));
            let textures = super::unpack(
                &value,
                if signed {
                    super::Signature::Signed
                } else {
                    super::Signature::Unsigned
                },
                &super::TEXTURE_URIS,
            );
            assert_eq!(textures.slim, slim && !url.contains("evil"));
            // Authlib rejects the whole payload if any URL is invalid,
            // including the allowed cape when the skin is disallowed.
            assert_eq!(textures.cape.is_some(), !url.contains("evil"));
            assert_eq!(parsed.skin.is_some(), !url.contains("evil"));
            assert!(std::sync::Arc::ptr_eq(&parsed, &cache.get(&profile)));
        }
    }
    for profile in [
        serde_json::json!({"properties": [{"name": "textures", "value": "!bad"}]}),
        serde_json::json!({"name": "Notch"}),
        serde_json::json!({}),
    ] {
        let parsed = cache.get(&profile);
        assert_eq!(*parsed, super::prepare_head(&profile));
        assert!(parsed.skin.is_none());
        assert!(std::sync::Arc::ptr_eq(&parsed, &cache.get(&profile)));
    }
    cache.entries.clear();
    for i in 0..super::MAX_HEAD_PROFILES {
        cache.get(&serde_json::json!({"id": i}));
    }
    assert_eq!(cache.entries.len(), super::MAX_HEAD_PROFILES);
    cache.get(&serde_json::json!({}));
    assert_eq!(cache.entries.len(), 1);
}

#[test]
fn head_profile_nbt_cache_tracks_value_changes() {
    let mut resolver = super::Resolver::new();
    let mut tag = horizon_core::nbt::Tag::String("Notch".into());
    let first = resolver.head_profile_nbt(&tag);
    assert_eq!(*first, crate::scoreboard::tag_to_json(&tag));
    assert!(std::sync::Arc::ptr_eq(
        &first,
        &resolver.head_profile_nbt(&tag)
    ));
    tag = horizon_core::nbt::Tag::String("Alex".into());
    assert_eq!(*resolver.head_profile_nbt(&tag), serde_json::json!("Alex"));
    for i in 0..super::MAX_HEAD_PROFILES {
        resolver.head_profile_nbt(&horizon_core::nbt::Tag::Int(i as i32));
    }
    assert!(resolver.heads.nbt.len() < super::MAX_HEAD_PROFILES);
}

/// A profile's `texture` names a pack texture, never a file outside the
/// packs: bad characters and `..` segments draw nothing.
#[test]
fn a_texture_patch_stays_inside_the_packs() {
    use super::valid_texture_id;
    assert!(valid_texture_id("ethereal", "entity/plush_blank"));
    assert!(valid_texture_id("minecraft", "entity/player/wide/steve"));
    assert!(!valid_texture_id("ethereal", "../../../secret"));
    assert!(!valid_texture_id("..", "entity/x"));
    assert!(!valid_texture_id("ethereal", "entity//x"));
    assert!(!valid_texture_id("Ethereal", "entity/x"));
    assert!(!valid_texture_id("ethereal", "entity\\x"));
    assert!(!valid_texture_id("", "entity/x"));
}

/// A pack reload swaps the atlas: its skin slots are blank, so a forgotten
/// table holds nothing and hands out slots from the start again, even for
/// skins drawn in the last frame.
#[test]
fn a_new_atlas_forgets_every_skin_slot() {
    use super::SkinSlots;
    let mut slots = SkinSlots::new(2);
    assert_eq!(slots.place("skins/a".into()), Some((0, None)));
    assert_eq!(slots.place("skins/b".into()), Some((1, None)));
    assert_eq!(slots.place("skins/c".into()), None);
    slots.forget();
    assert!(!slots.contains("skins/a"));
    assert!(!slots.contains("skins/b"));
    assert_eq!(slots.place("skins/c".into()), Some((0, None)));
    assert_eq!(slots.place("skins/a".into()), Some((1, None)));
}

/// The launcher's offline skin: a 64x64 or legacy 64x32 PNG laid out as
/// a downloaded skin, slim only for the `slim` model; anything else is
/// refused and the player keeps their default skin.
#[test]
fn offline_skins_read_like_downloaded_ones() {
    let png = |w: u32, h: u32| {
        let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgba)
            .unwrap();
        (out, rgba)
    };
    let dir = std::env::temp_dir().join(format!("horizon-offline-skin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("steve.png");
    for (h, model, slim) in [(64, "slim", true), (32, "classic", false), (64, "", false)] {
        let (bytes, rgba) = png(64, h);
        std::fs::write(&file, bytes).unwrap();
        let (skin, is_slim) = super::read_offline_skin(&file, model).unwrap();
        assert_eq!(skin, super::process_legacy_skin(64, h, &rgba).unwrap());
        assert_eq!(skin.len(), 64 * 64 * 4);
        assert_eq!(is_slim, slim);
    }
    std::fs::write(&file, png(32, 32).0).unwrap();
    assert!(super::read_offline_skin(&file, "slim").is_err());
    std::fs::write(&file, b"not a png").unwrap();
    assert!(super::read_offline_skin(&file, "slim").is_err());
    assert!(super::read_offline_skin(&dir.join("missing.png"), "").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cached_skins_keep_payload_signature_and_location() {
    use super::{Signature, Textures, cape_location, skin_location, texture_uris, unpack_known};
    use base64::Engine;
    let url = texture_uris()[0].replace("{textureId}", "");
    let skin_url = format!("{url}skin");
    let cape_url = format!("{url}cape");
    let elytra_url = format!("{url}elytra");
    let json = serde_json::json!({"textures": {
        "SKIN": {"url": skin_url, "metadata": {"model": "slim"}},
        "CAPE": {"url": cape_url},
        "ELYTRA": {"url": elytra_url},
    }});
    let value = base64::engine::general_purpose::STANDARD.encode(json.to_string());
    let mut expected = Textures {
        skin: Some(skin_url),
        slim: true,
        cape: Some(cape_url),
        elytra: Some(elytra_url),
        signed: false,
    };
    let hash = "abc";
    let skin = super::location_of("skins/", hash);
    let cape = super::location_of("capes/", hash);
    for _ in 0..2 {
        for signature in [Signature::Unsigned, Signature::Signed, Signature::Invalid] {
            expected.signed = signature == Signature::Signed;
            assert_eq!(unpack_known(&value, signature), expected);
            assert_eq!(unpack_known("not base64!", signature), Textures::default());
        }
        assert_eq!(skin_location(hash), skin);
        assert_eq!(cape_location(hash), cape);
    }
}

#[test]
fn cached_skins_bound_obsolete_string_allocations() {
    use super::{LOCATIONS, SKIN_MEMO_BYTES, Signature, Textures, UNPACKED};
    UNPACKED.with_borrow_mut(|memo| *memo = Default::default());
    LOCATIONS.with_borrow_mut(|memo| *memo = Default::default());
    // Each rejected payload fits Property's 32767 UTF-16-unit network limit.
    let padding = "\u{0800}".repeat(32759);
    let mut first = String::new();
    for i in 0..64 {
        let value = format!("{i:08}{padding}");
        if i == 0 {
            first = value.clone();
        }
        assert_eq!(
            super::unpack_known(&value, Signature::Unsigned),
            Textures::default()
        );
        assert_eq!(
            super::skin_location(&value),
            super::location_of("skins/", &value)
        );
    }
    UNPACKED.with_borrow(|memo| {
        let bytes: usize = memo.values.keys().map(|(value, _)| value.capacity()).sum();
        assert!(
            bytes <= SKIN_MEMO_BYTES,
            "rejected payloads retained {bytes} bytes"
        );
        assert!(
            memo.get(&(first.clone(), Signature::Unsigned as u8))
                .is_none()
        );
    });
    LOCATIONS.with_borrow(|memo| {
        let bytes: usize = memo
            .values
            .iter()
            .map(|((prefix, hash), (location, _))| {
                prefix.capacity() + hash.capacity() + location.capacity()
            })
            .sum();
        assert!(bytes <= SKIN_MEMO_BYTES, "locations retained {bytes} bytes");
        assert!(memo.get(&("skins/".to_owned(), first)).is_none());
    });
    // Bypassing retention is not rejecting input or changing its result.
    let huge = "!".repeat(SKIN_MEMO_BYTES + 1);
    assert_eq!(
        super::unpack_known(&huge, Signature::Unsigned),
        Textures::default()
    );
    assert_eq!(
        super::skin_location(&huge),
        super::location_of("skins/", &huge)
    );
}

// Set HORIZON_MEASURE_SKINS=1 and run this test with --nocapture to print the timings.
#[test]
fn measure_repeated_skin_lookups() {
    if std::env::var("HORIZON_MEASURE_SKINS").as_deref() != Ok("1") {
        return;
    }
    use super::{Signature, location_of, skin_location, texture_uris, unpack, unpack_known};
    use base64::Engine;
    use std::{hint::black_box, time::Instant};

    const RUNS: usize = 21;
    const CALLS: usize = 256;
    fn measure<T>(mut call: impl FnMut() -> T) -> u128 {
        let start = Instant::now();
        for _ in 0..CALLS {
            black_box(call());
        }
        start.elapsed().as_nanos() / CALLS as u128
    }

    let hash = "abcdef0123456789";
    let uri = texture_uris()[0].replace("{textureId}", "");
    let payload = serde_json::json!({"textures":{"SKIN":{
        "url":format!("{uri}{hash}"), "metadata":{"model":"slim"}
    }}});
    let value = base64::engine::general_purpose::STANDARD.encode(payload.to_string());
    let decode = || measure(|| unpack(black_box(&value), Signature::Unsigned, texture_uris()));
    let recall = || measure(|| unpack_known(black_box(&value), Signature::Unsigned));
    let compute = || measure(|| location_of("skins/", black_box(hash)));
    let lookup = || measure(|| skin_location(black_box(hash)));
    for _ in 0..2 {
        decode();
        recall();
        compute();
        lookup();
    }
    let mut samples = [[0; RUNS]; 4];
    for run in 0..RUNS {
        let (decode_ns, recall_ns, compute_ns, lookup_ns) = if run % 2 == 0 {
            (decode(), recall(), compute(), lookup())
        } else {
            let (lookup_ns, compute_ns, recall_ns, decode_ns) =
                (lookup(), compute(), recall(), decode());
            (decode_ns, recall_ns, compute_ns, lookup_ns)
        };
        for (series, nanos) in samples
            .iter_mut()
            .zip([decode_ns, recall_ns, compute_ns, lookup_ns])
        {
            series[run] = nanos;
        }
    }
    println!("one textures payload and skin hash, {RUNS} runs of {CALLS} calls");
    for (name, mut series) in ["unpack", "unpack_cached", "location", "location_cached"]
        .into_iter()
        .zip(samples)
    {
        series.sort_unstable();
        let p95 = (RUNS * 95).div_ceil(100) - 1;
        println!(
            "{name}_ns median={} p95={} worst={}",
            series[RUNS / 2],
            series[p95],
            series[RUNS - 1]
        );
    }
}

/// `MinecraftServicesDiscoveryService`: another environment's document
/// names its own texture host; one that lists none names nothing.
#[test]
fn texture_uris_come_from_the_discovery_document() {
    use super::{Signature, discovery_texture_uris, unpack};
    let doc = serde_json::json!({"discovery": {"profiles": {"endpoints": {"getTexture": {
        "validUris": ["https://skins.example.org/t/{textureId}"]
    }}}}});
    let uris = discovery_texture_uris(&doc).unwrap();
    assert_eq!(uris, ["https://skins.example.org/t/{textureId}"]);
    // {"textures":{"SKIN":{"url":"https://skins.example.org/t/abc"}}}
    let ours =
        "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vc2tpbnMuZXhhbXBsZS5vcmcvdC9hYmMifX19";
    assert_eq!(
        unpack(ours, Signature::Signed, &uris).skin.as_deref(),
        Some("https://skins.example.org/t/abc")
    );
    assert_eq!(
        unpack(ours, Signature::Signed, &super::TEXTURE_URIS).skin,
        None
    );
    let none = serde_json::json!({"discovery": {"profiles": {"endpoints": {}}}});
    assert_eq!(discovery_texture_uris(&none), None);
    let empty = serde_json::json!({"discovery": {"profiles": {"endpoints": {"getTexture": {"validUris": []}}}}});
    assert_eq!(discovery_texture_uris(&empty), None);
}

/// `MinecraftProfileTexture.getMetadata("model")`: `slim` marks a slim
/// skin; no metadata is the wide (classic) model.
#[test]
fn a_skins_model_comes_from_its_metadata() {
    use super::{Signature, TEXTURE_URIS, unpack};
    let slim = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYyIsIm1ldGFkYXRhIjp7Im1vZGVsIjoic2xpbSJ9fX19";
    let wide = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYyJ9fX0=";
    let t = unpack(slim, Signature::Signed, &TEXTURE_URIS);
    assert_eq!(
        t.skin.as_deref(),
        Some("https://textures.minecraft.net/texture/abc")
    );
    assert!(t.slim);
    assert!(!unpack(wide, Signature::Signed, &TEXTURE_URIS).slim);
}
/// Authlib's `MinecraftServicesSessionService` rejects the whole profile in
/// `unpackTextures` when any texture URL is outside the allowed origins.
#[test]
fn unpack_rejects_the_skin_when_another_texture_is_rejected() {
    use super::{Signature, TEXTURE_URIS, unpack};
    let mixed = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL3NraW4xIn0sICJDQVBFIjogeyJ1cmwiOiAiaHR0cHM6Ly9ldmlsLmV4YW1wbGUvdGV4dHVyZS9jYXBlMSJ9fX0=";
    let t = unpack(mixed, Signature::Unsigned, &TEXTURE_URIS);
    assert_eq!(t, super::Textures::default());
}
#[test]
fn profiles_parse_like_resolvable_profiles() {
    use super::{NameOrId, parse_profile};
    // A bare name is `createUnresolved`: dynamic by name, and its partial
    // id is the name's offline UUID.
    let p = parse_profile(&serde_json::json!("Notch"));
    assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
    assert_eq!(p.id, horizon_protocol::crypto::offline_uuid("Notch"));
    assert!(p.textures.is_none());
    // A name-only compound resolves the same way.
    let p = parse_profile(&serde_json::json!({"name": "Notch"}));
    assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
    // An id-only compound resolves by id (int array or UUID string).
    let id = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef_u128;
    let ints: Vec<i64> = [
        (id >> 96) as i32 as i64,
        (id >> 64) as i32 as i64,
        (id >> 32) as i32 as i64,
        id as i32 as i64,
    ]
    .into();
    let p = parse_profile(&serde_json::json!({"id": ints}));
    assert_eq!(p.dynamic, Some(NameOrId::Id(id)));
    let p = parse_profile(&serde_json::json!({"id": "01234567-89ab-cdef-0123-4567abcdef00"}));
    assert_eq!(
        p.dynamic,
        Some(NameOrId::Id(0x0123_4567_89ab_cdef_0123_4567_abcd_ef00))
    );
    // Name and id but no properties is Static: it never resolves, and its
    // default skin keys off the id.
    let p = parse_profile(&serde_json::json!({"name": "Notch", "id": ints}));
    assert!(p.dynamic.is_none());
    assert_eq!(p.id, id);
    // A `textures` property makes it Static (unsigned and signed).
    let p = parse_profile(&serde_json::json!({
        "properties": [{"name": "textures", "value": "v"}]
    }));
    assert!(p.dynamic.is_none());
    assert_eq!(p.textures, Some(("v".into(), None)));
    let p = parse_profile(&serde_json::json!({
        "properties": [{"name": "textures", "value": "v", "signature": "s"}]
    }));
    // Carried raw: presence alone never reads as signed here.
    assert_eq!(p.textures, Some(("v".into(), Some("s".into()))));
    // Empty properties leave it dynamic.
    let p = parse_profile(&serde_json::json!({"name": "Notch", "properties": []}));
    assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
}

#[test]
fn services_profile_answers_give_the_active_skin_and_cape() {
    let profile = serde_json::json!({
        "skins": [
            {"state": "INACTIVE", "url": "https://textures.minecraft.net/texture/old"},
            {"state": "ACTIVE", "url": "https://textures.minecraft.net/texture/skin1", "variant": "CLASSIC"}
        ],
        "capes": [{"state": "ACTIVE", "url": "http://textures.minecraft.net/texture/cape1"}]
    });
    let t = super::services_profile_textures(&profile);
    assert_eq!(
        t.skin.as_deref(),
        Some("https://textures.minecraft.net/texture/skin1")
    );
    assert_eq!(
        t.cape.as_deref(),
        Some("http://textures.minecraft.net/texture/cape1")
    );
    assert!(!t.signed);
    let elsewhere = serde_json::json!({"skins": [{"state": "ACTIVE", "url": "https://evil.example/texture/x"}]});
    assert_eq!(
        super::services_profile_textures(&elsewhere),
        super::Textures::default()
    );
    assert_eq!(
        super::services_profile_textures(&serde_json::json!({})),
        super::Textures::default()
    );
}

/// `getByName` and `getProfileById` answer from the services the
/// discovery document names; a profile resolves through both.
#[test]
#[ignore = "daily"]
fn profiles_resolve_through_the_services() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let reply = |status: &str, body: &str| {
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        for stream in listener.incoming().take(3) {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            while reader.read_line(&mut String::new()).unwrap() > 2 {}
            let body = if line.contains("/users/profiles/minecraft/") {
                r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}"#
            } else if line.contains("/session/minecraft/profile/")
                && line.contains("unsigned=false")
            {
                r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch","properties":[{"name":"textures","value":"dmFsdWU=","signature":"c2ln"}]}"#
            } else {
                "{}"
            };
            stream.write_all(reply("200 OK", body).as_bytes()).unwrap();
        }
    });
    let doc = serde_json::json!({"discovery": {
        "profiles": {"endpoints": {"getByName": {"uri": format!("{base}/users/profiles/minecraft/{{name}}")}}},
        "session": {"endpoints": {"getProfileById": {"uri": format!("{base}/session/minecraft/profile/{{profileId}}")}}},
    }});
    let resolved = super::resolve_profile(&super::NameOrId::Name("Notch".into()), &doc).unwrap();
    assert_eq!(resolved.id, 0x069a_79f4_44e9_4726_a5be_fca9_0e38_aaf5);
    assert_eq!(resolved.name, "Notch");
    assert_eq!(
        resolved.properties,
        vec![(
            "textures".to_owned(),
            "dmFsdWU=".to_owned(),
            Some("c2ln".to_owned())
        )]
    );
    let by_id = super::resolve_profile(&super::NameOrId::Id(resolved.id), &doc).unwrap();
    assert_eq!(by_id.name, "Notch");
    // A discovery without `profiles`/`getByName` resolves no name.
    let doc = serde_json::json!({"discovery": {
        "session": {"endpoints": {"getProfileById": {"uri": format!("{base}/session/minecraft/profile/{{profileId}}")}}},
    }});
    assert!(super::resolve_profile(&super::NameOrId::Name("Notch".into()), &doc).is_none());
}

/// More skins drawn every frame than there are slots (#3829): a frame's
/// uploads used to push out skins drawn the frame before, which then
/// uploaded again and pushed out others, so the drawn skins went missing
/// in turn. Those drawn keep their slots; the rest wait.
#[test]
fn skins_drawn_last_frame_keep_their_slots() {
    let mut d = super::Downloader::new(std::env::temp_dir().join("horizon-test-skin-slots"));
    let skins: Vec<String> = (0..6).map(|i| format!("skins/{i}")).collect();
    for (i, s) in skins.iter().enumerate() {
        d.remember(s.clone(), vec![i as u8]);
    }
    let mut slots = super::SkinSlots::new(4);
    let mut last: Option<Vec<String>> = None;
    for frame in 0..8 {
        // draw_tab_list: the downloads that finished go to the atlas.
        slots.next_frame(d.take_drawn());
        let mut uploads = 0;
        for (location, _) in d.take_ready() {
            if slots.place(location).is_some() {
                uploads += 1;
            }
        }
        // update_remote_skins: every skin is drawn, from its slot, or
        // asked for again while it has none.
        let mut shown = Vec::new();
        for s in &skins {
            if slots.contains(s) {
                d.drawn(s);
                shown.push(s.clone());
            } else {
                d.again(s);
            }
        }
        if frame >= 2 {
            assert_eq!(uploads, 0, "frame {frame} uploaded again");
            assert_eq!(Some(&shown), last.as_ref(), "frame {frame} lost a skin");
        }
        // The first frame asks for the skins; from the next, four show.
        assert_eq!(shown.len(), if frame == 0 { 0 } else { 4 });
        last = Some(shown);
    }
    // A skin no longer drawn gives up its slot to a waiting one.
    let mut slots = super::SkinSlots::new(2);
    slots.next_frame(Default::default());
    assert_eq!(slots.place("skins/a".into()), Some((0, None)));
    assert_eq!(slots.place("skins/b".into()), Some((1, None)));
    assert_eq!(slots.place("skins/c".into()), None);
    slots.next_frame(["skins/b".to_owned()].into());
    assert_eq!(
        slots.place("skins/c".into()),
        Some((0, Some("skins/a".into())))
    );
    // Stored this frame, kept through it.
    assert_eq!(slots.place("skins/d".into()), None);
    assert!(slots.contains("skins/b") && slots.contains("skins/c"));
}

/// The map slots no map took hold skins too. A map that takes one back leaves its skins
/// without a slot, and only them; while none is left, no image is read again for nothing.
#[test]
fn lent_slots_hold_skins_until_they_are_taken_back() {
    let mut slots = super::SkinSlots::new(2);
    let skin = |i: usize| format!("skins/{i}");
    assert_eq!(slots.lend(4), Vec::<String>::new());
    slots.next_frame(Default::default());
    assert_eq!(slots.room(), 6);
    for i in 0..6 {
        assert_eq!(slots.place(skin(i)), Some((i, None)));
    }
    assert_eq!((slots.place(skin(6)), slots.room()), (None, 0));
    let mut lost = slots.lend(2);
    lost.sort();
    assert_eq!(lost, [skin(4), skin(5)]);
    assert!((0..4).all(|i| slots.contains(&skin(i))));
    assert_eq!((slots.place(skin(6)), slots.room()), (None, 0));
    // Skin 1 is no longer drawn: its slot, not a lent one that is gone.
    slots.next_frame([skin(0), skin(2), skin(3)].into());
    assert_eq!(slots.place(skin(6)), Some((1, Some(skin(1)))));

    let mut d = super::Downloader::new(std::env::temp_dir().join("horizon-test-skin-room"));
    for i in 0..3 {
        d.remember(skin(i), vec![i as u8]);
    }
    d.set_room(2);
    assert_eq!([0, 1, 2].map(|i| d.again(&skin(i))), [true, true, false]);
    assert_eq!(d.take_ready().len(), 2);
}

/// A skin evicted from the atlas re-uploads (`again`), once per ask.
#[test]
fn evicted_skins_upload_again() {
    let mut d = super::Downloader::new(std::env::temp_dir().join("horizon-test-skins"));
    d.remember("skins/abc".into(), vec![1, 2, 3]);
    assert!(d.again("skins/abc"));
    assert!(!d.again("skins/missing"));
    // Once queued, more asks do not pile up uploads.
    assert!(d.again("skins/abc"));
    assert_eq!(
        d.take_ready(),
        vec![("skins/abc".to_owned(), vec![1, 2, 3])]
    );
    assert!(d.take_ready().is_empty());
    assert!(d.again("skins/abc"));
    assert_eq!(d.take_ready().len(), 1);
    // The first upload marks the location queued too: an `again` before
    // `take_ready` does not put the same skin in the atlas twice.
    d.queue("skins/def".into(), vec![4]);
    assert!(d.again("skins/def"));
    assert_eq!(d.take_ready(), vec![("skins/def".to_owned(), vec![4])]);
    // A ready texture whose image can't be had again (a processor refuses it now) is dropped, so
    // `state` loads it on a worker instead of `again` decoding it every frame.
    let key = (super::Kind::Skin, "gone".to_owned());
    d.set_state(key.clone(), super::Download::Ready);
    assert!(!d.again(&super::skin_location("gone")));
    assert!(!d.states.contains_key(&key) && !d.state_order.contains(&key));
}

/// A cape fills the top half of a 64x64 slot; a larger one is scaled to 64x32.
#[test]
fn capes_fill_the_top_half_of_a_slot() {
    let at = |x: usize, y: usize| (y * 64 + x) * 4;
    let legacy = super::process_cape(22, 17, &[7; 22 * 17 * 4]).unwrap();
    assert_eq!(legacy.len(), 64 * 64 * 4);
    assert_eq!(legacy[at(21, 16)], 7);
    assert_eq!(legacy[at(22, 16)], 0);
    let mut hd = vec![0u8; 128 * 64 * 4];
    hd[(62 * 128 + 126) * 4] = 9;
    let hd = super::process_cape(128, 64, &hd).unwrap();
    assert_eq!(hd[at(63, 31)], 9);
    assert_eq!(hd[at(0, 32)], 0);
    assert!(super::process_cape(64, 32, &[0; 4]).is_none());
    let textures = super::Textures {
        cape: Some("http://textures.minecraft.net/texture/abc".into()),
        ..Default::default()
    };
    let cape = super::cape(&textures).unwrap();
    assert_eq!(
        cape["capes/".len()..],
        super::skin_location("abc")["skins/".len()..]
    );
}

include!("tests_resolver.rs");
