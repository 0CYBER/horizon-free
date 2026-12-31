#[test]
fn profile_components_supply_unsigned_head_skins() {
    let value = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
    let profile = serde_json::json!({"properties": [{"name": "textures", "value": value}]});
    assert_eq!(
        super::profile_skin_url(&profile).as_deref(),
        Some("https://textures.minecraft.net/texture/abc123")
    );
    let other = serde_json::json!({"properties": [{"name": "other", "value": value}]});
    assert_eq!(super::profile_skin_url(&other), None);
    let bad = serde_json::json!({"properties": [{"name": "textures", "value": "not base64"}]});
    assert_eq!(super::profile_skin_url(&bad), None);
    assert_eq!(super::profile_skin_url(&serde_json::json!({})), None);
}

/// Textures come over plain HTTP too (a local server here; https is the
/// same request through rustls), and only 2xx answers count.
#[test]
#[ignore = "daily"]
fn http_get_reads_2xx_bodies() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().take(2) {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            while reader.read_line(&mut String::new()).unwrap() > 2 {}
            let reply: &[u8] = if line.contains("/texture/abc") {
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nPNG!"
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            stream.write_all(reply).unwrap();
        }
    });
    assert_eq!(
        http_get(&format!("{base}/texture/abc")),
        Some(b"PNG!".to_vec())
    );
    assert_eq!(http_get(&format!("{base}/texture/missing")), None);
}

/// A connection of its own cost each texture a TCP and a TLS handshake.
#[test]
#[ignore = "daily"]
fn textures_share_a_connection() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        // The first connection alone is answered.
        let mut stream = listener.accept().unwrap().0;
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {}
            let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{path}",
                path.len()
            )
            .unwrap();
        }
    });
    for path in ["/texture/a", "/texture/b", "/texture/c"] {
        assert_eq!(http_get(&format!("{base}{path}")), Some(path.into()));
    }
}

use super::*;

#[test]
fn skull_block_entity_profiles_supply_head_skins() {
    let value = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
    let profile = horizon_core::nbt::parse_snbt(&format!(
            r#"{{name:"T",id:[I;-158327916,1572358581,-2125825222,-487948715],properties:[{{name:"textures",value:"{value}"}}]}}"#
        ))
        .unwrap()
        .0;
    assert_eq!(
        super::profile_skin_url_nbt(&profile).as_deref(),
        Some("https://textures.minecraft.net/texture/abc123")
    );
    assert_eq!(
        super::profile_uuid_nbt(&profile),
        Some(
            [-158327916, 1572358581, -2125825222, -487948715]
                .iter()
                .fold(0u128, |a, &w: &i32| (a << 32) | u128::from(w as u32))
        )
    );
    // A name-only profile (a string tag) has no properties: no url, no id.
    let named = horizon_core::nbt::Tag::String("MHF_Blaze".into());
    assert_eq!(super::profile_skin_url_nbt(&named), None);
    assert_eq!(super::profile_uuid_nbt(&named), None);
    // A uuid in string form decodes too.
    let text_id =
        horizon_core::nbt::parse_snbt(r#"{name:"T",id:"e843a1f4-0000-0001-0000-000200000003"}"#)
            .unwrap()
            .0;
    assert_eq!(
        super::profile_uuid_nbt(&text_id),
        Some(u128::from_str_radix("e843a1f4000000010000000200000003", 16).unwrap())
    );
}

/// `PlayerSkin.Patch.MAP_CODEC` on NBT: each field decodes on its own
/// (`Identifier.CODEC` for the textures, exactly `slim`/`wide` for the
/// model), and a malformed field drops without taking its valid
/// siblings — or the rest of the profile — with it.
#[test]
fn a_malformed_patch_field_drops_only_itself_in_nbt() {
    use horizon_core::nbt::Tag;
    let string = |s: &str| Tag::String(s.into());
    let valid = Tag::compound([
        ("texture", string("entity/player/steve")),
        ("cape", string("minecraft:cape/hero")),
        ("elytra", string("mod:elytra/wing")),
        ("model", string("slim")),
    ]);
    assert_eq!(
        super::profile_patch_nbt(&valid),
        super::ProfilePatch {
            texture: Some("minecraft:entity/player/steve".into()),
            cape: Some("minecraft:cape/hero".into()),
            elytra: Some("mod:elytra/wing".into()),
            slim: Some(true),
        }
    );
    assert_eq!(
        super::profile_texture_nbt(&valid).as_deref(),
        Some("minecraft:entity/player/steve")
    );
    // An uppercase path, a space in the cape and an unknown model each
    // drop alone; the valid elytra survives.
    let mixed = Tag::compound([
        ("texture", string("minecraft:Path")),
        ("cape", string("minecraft:bad cape")),
        ("elytra", string("mod:elytra/wing")),
        ("model", string("bogus")),
    ]);
    assert_eq!(
        super::profile_patch_nbt(&mixed),
        super::ProfilePatch {
            texture: None,
            cape: None,
            elytra: Some("mod:elytra/wing".into()),
            slim: None,
        }
    );
    assert_eq!(super::profile_texture_nbt(&mixed), None);
    // The `..` namespace, a second colon and non-string fields are
    // malformed; `wide` still decodes beside a bad texture, and the
    // legacy services id `default` is not a model codec name.
    let bad = Tag::compound([
        ("texture", string("..:x")),
        ("cape", string("ns:path:extra")),
        ("elytra", Tag::Int(3)),
        ("model", string("wide")),
    ]);
    assert_eq!(
        super::profile_patch_nbt(&bad),
        super::ProfilePatch {
            texture: None,
            cape: None,
            elytra: None,
            slim: Some(false),
        }
    );
    for model in ["default", "SLIM"] {
        let profile = Tag::compound([("model", string(model))]);
        assert_eq!(super::profile_patch_nbt(&profile).slim, None, "{model}");
    }
    let numeric_model = Tag::compound([("model", Tag::Int(0))]);
    assert_eq!(super::profile_patch_nbt(&numeric_model).slim, None);
}

/// The JSON head-profile form decodes the same patch, and `head_skin`
/// applies it per field: a bad model never stops a good texture, and a
/// malformed texture falls back to the profile's default skin.
#[test]
fn a_malformed_patch_field_drops_only_itself_in_json() {
    assert_eq!(
        super::profile_patch_json(&serde_json::json!({
            "texture": "dloppi:companion",
            "cape": "BAD!!:cape",
            "model": "default",
        })),
        super::ProfilePatch {
            texture: Some("dloppi:companion".into()),
            cape: None,
            elytra: None,
            slim: None,
        }
    );
    assert_eq!(
        super::profile_patch_json(&serde_json::Value::String("Notch".into())),
        super::ProfilePatch::default()
    );
    let mut resolver = super::Resolver::new();
    let mut downloads = super::Downloader::new(std::env::temp_dir().join("horizon-test-skins"));
    let profile = serde_json::json!({"texture": "minecraft:entity/player/steve", "model": "bogus"});
    assert_eq!(
        super::head_skin(&profile, &mut resolver, &mut downloads, |location| {
            location == "entity/player/steve"
        }),
        "entity/player/steve"
    );
    let profile = serde_json::json!({"texture": "minecraft:Bad Path"});
    assert_eq!(
        super::head_skin(&profile, &mut resolver, &mut downloads, |_| true),
        crate::tab_list::default_skin(0)
    );
}

#[test]
fn face_skin_returns_default_until_uploaded_to_atlas() {
    let uuid: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
    let default = crate::tab_list::default_skin(uuid);
    let textures_b64 = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
    let location = super::skin_location("abc123");

    let mut resolver = super::Resolver::new();
    let mut downloads = super::Downloader::new(std::env::temp_dir().join("horizon-test-face-skin"));

    // 1. Profile lookup pending -> default skin.
    resolver.entries.insert(
        super::NameOrId::Id(uuid),
        super::Entry {
            touched: std::time::Instant::now(),
            resolved: None,
            skin: None,
        },
    );
    assert_eq!(
        super::face_skin(uuid, &mut resolver, &mut downloads, |_| true),
        default
    );

    // 2. Profile resolved, skin download pending -> default skin.
    resolver.entries.insert(
        super::NameOrId::Id(uuid),
        super::Entry {
            touched: std::time::Instant::now(),
            resolved: Some(Some(super::ResolvedProfile {
                id: uuid,
                name: "Tester".into(),
                properties: vec![("textures".into(), textures_b64.into(), None)],
            })),
            skin: None,
        },
    );
    downloads.states.insert(
        (super::Kind::Skin, "abc123".into()),
        super::Download::Pending,
    );
    assert_eq!(
        super::face_skin(uuid, &mut resolver, &mut downloads, |_| true),
        default
    );

    // 3. Skin downloaded, not yet in atlas -> default skin.
    downloads
        .states
        .insert((super::Kind::Skin, "abc123".into()), super::Download::Ready);
    assert_eq!(
        super::face_skin(uuid, &mut resolver, &mut downloads, |_| false),
        default
    );

    // 4. Skin in atlas -> returns skins/<sha1> and marks it drawn.
    assert_eq!(
        super::face_skin(uuid, &mut resolver, &mut downloads, |loc| loc == location),
        location
    );
    assert!(downloads.take_drawn().contains(&location));
}

#[test]
fn face_skin_paces_new_lookups_through_the_mod_budget() {
    let uuid: u128 = 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef;
    let mut resolver = super::Resolver::new();
    // Exhaust the minute's mod budget; the refill timestamp is pushed out
    // so no slot is earned back during the call.
    resolver.lookups = 0;
    resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut downloads =
        super::Downloader::new(std::env::temp_dir().join("horizon-test-face-skin-paced"));

    assert_eq!(
        super::face_skin(uuid, &mut resolver, &mut downloads, |_| true),
        crate::tab_list::default_skin(uuid)
    );
    // Paced pending answers are not cached (a later call retries once a
    // slot frees) and no fetch is started on the game's slot.
    assert!(!resolver.entries.contains_key(&super::NameOrId::Id(uuid)));
    assert_eq!(resolver.lookups, 0);
}

#[test]
fn base64_and_texture_hash() {
    assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
    assert_eq!(base64_decode("aGk").unwrap(), b"hi");
    assert!(base64_decode("a").is_none());
    assert!(base64_decode("aGk=x").is_none());
    assert_eq!(
        texture_hash("http://textures.minecraft.net/texture/abc.png?x=1").unwrap(),
        "abc"
    );
}

/// `SkinManager.registerTextures` waits on the skin, cape and elytra
/// together (`CompletableFuture.allOf`): a cape or elytra that cannot be
/// fetched, or whose URL has no hash, fails the profile, and the player
/// shows the default skin, as the skin's own failure does.
#[test]
fn a_failed_cape_or_elytra_shows_the_default_skin() {
    let textures = super::Textures {
        skin: Some("https://textures.minecraft.net/texture/skin1".into()),
        cape: Some("https://textures.minecraft.net/texture/cape1".into()),
        elytra: Some("https://textures.minecraft.net/texture/elytra1".into()),
        signed: true,
        slim: false,
    };
    let all_ready = super::lookup(&textures, true, |_, _| super::Download::Ready);
    assert_eq!(all_ready, Some(Some(super::skin_location("skin1"))));
    for failing in [super::Kind::Skin, super::Kind::Cape, super::Kind::Elytra] {
        let skin = super::lookup(&textures, true, |kind, _| {
            if kind == failing {
                super::Download::Failed
            } else {
                super::Download::Ready
            }
        });
        assert_eq!(skin, None, "{failing:?} failed");
    }
    let bad_cape_url = super::Textures {
        cape: Some("no-scheme".into()),
        ..textures.clone()
    };
    assert_eq!(
        super::lookup(&bad_cape_url, true, |_, _| super::Download::Ready),
        None
    );
}

/// `SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE`: gated on debug being enabled
/// (`MC_DEBUG_ENABLED`), the flag property present and empty or `true` as
/// `Boolean.parseBoolean` reads it; under it the lookup shows the whole default
/// skin even with every download ready.
#[test]
fn the_debug_default_skin_override_forces_the_default_skin() {
    assert!(!super::debug_flag(None, Some("true")));
    assert!(!super::debug_flag(Some("false"), Some("true")));
    assert!(super::debug_flag(Some("true"), Some("")));
    assert!(super::debug_flag(Some("TRUE"), Some("True")));
    assert!(!super::debug_flag(Some("true"), Some("false")));
    assert!(!super::debug_flag(Some("true"), None));
    let textures = super::Textures {
        skin: Some("https://textures.minecraft.net/texture/skin1".into()),
        cape: Some("https://textures.minecraft.net/texture/cape1".into()),
        signed: true,
        slim: false,
        ..Default::default()
    };
    assert_eq!(
        super::lookup_with(&textures, true, |_, _| super::Download::Ready, true),
        None
    );
    assert_eq!(
        super::lookup_with(&textures, true, |_, _| super::Download::Ready, false),
        Some(Some(super::skin_location("skin1")))
    );
}

/// Authlib's property check with a test RSA key: its own signature over
/// the value verifies (`SHA1withRSA`), a signature over anything else
/// or unreadable base64 is invalid, no signature is unsigned, and no
/// keys vouch for nothing.
#[test]
fn a_textures_signature_verifies_against_the_property_keys() {
    use base64::Engine;
    use horizon_protocol::rsa::RsaPrivateKey;
    let key = RsaPrivateKey::generate(1024).unwrap();
    let value = super::pack(&super::Textures {
        skin: Some("https://textures.minecraft.net/texture/skin1".into()),
        cape: Some("https://textures.minecraft.net/texture/cape1".into()),
        ..super::Textures::default()
    });
    let sign = |payload: &str| {
        base64::engine::general_purpose::STANDARD
            .encode(key.sign(SignatureHash::Sha1, payload.as_bytes()).unwrap())
    };
    let valid = sign(&value);
    let keys = [key.public.clone()];
    assert_eq!(
        super::verify_property(&value, Some(&valid), &keys),
        super::Signature::Signed
    );
    assert_eq!(
        super::verify_property(&value, Some(&sign("forged")), &keys),
        super::Signature::Invalid
    );
    assert_eq!(
        super::verify_property(&value, Some("not base64!"), &keys),
        super::Signature::Invalid
    );
    assert_eq!(
        super::verify_property(&value, None, &keys),
        super::Signature::Unsigned
    );
    assert_eq!(
        super::verify_property(&value, Some(&valid), &[]),
        super::Signature::Invalid
    );
    // The resolved-profile form carries the verified state, not presence.
    let profile = super::ResolvedProfile {
        id: 7,
        name: "Notch".into(),
        properties: vec![("textures".into(), value.clone(), Some(valid.clone()))],
    };
    assert_eq!(
        profile.textures(&keys),
        Some((value.clone(), super::Signature::Signed))
    );
    let forged = super::ResolvedProfile {
        properties: vec![("textures".into(), value.clone(), Some(sign("forged")))],
        ..profile
    };
    assert_eq!(
        forged.textures(&keys),
        Some((value, super::Signature::Invalid))
    );
}

/// The remembered answer belongs to the keys that gave it: other keys judge the same
/// property afresh, both ways.
#[test]
fn a_remembered_signature_does_not_outlive_its_keys() {
    use base64::Engine;
    use horizon_protocol::rsa::RsaPrivateKey;
    let key = RsaPrivateKey::generate(1024).unwrap();
    let other = RsaPrivateKey::generate(1024).unwrap();
    let signature = base64::engine::general_purpose::STANDARD
        .encode(key.sign(SignatureHash::Sha1, b"value").unwrap());
    let key_again = key.public.clone();
    for (keys, expected) in [
        (vec![], super::Signature::Invalid),
        (vec![key.public.clone()], super::Signature::Signed),
        (vec![other.public.clone()], super::Signature::Invalid),
        (vec![other.public, key.public], super::Signature::Signed),
    ] {
        for _ in 0..2 {
            assert_eq!(
                super::verify_property("value", Some(&signature), &keys),
                expected
            );
        }
    }
    // A repeated question is answered from memory, without asking RSA again: plant an
    // answer the check never gives for a signed property, and it comes back.
    let keys = [key_again];
    let ask = || super::verify_property("value", Some(&signature), &keys);
    assert_eq!(ask(), super::Signature::Signed);
    super::VERIFIED.with_borrow_mut(|(_, known)| {
        let asked = ("value".to_owned(), signature.clone());
        assert_eq!(known.get(&asked), Some(&super::Signature::Signed));
        known.remember(asked, super::Signature::Unsigned, 0);
    });
    assert_eq!(ask(), super::Signature::Unsigned);
}

/// A remote profile whose `textures` signature the property keys do not
/// vouch for resolves to the default skin under a secure lookup, while
/// the same payload validly signed resolves whole.
#[test]
fn a_forged_textures_signature_resolves_to_the_default_skin() {
    use base64::Engine;
    use horizon_protocol::rsa::RsaPrivateKey;
    let key = RsaPrivateKey::generate(1024).unwrap();
    let other = RsaPrivateKey::generate(1024).unwrap();
    let value = super::pack(&super::Textures {
        skin: Some("https://textures.minecraft.net/texture/skin1".into()),
        ..super::Textures::default()
    });
    let encode = |payload: &[u8]| base64::engine::general_purpose::STANDARD.encode(payload);
    // Signed by another key entirely: presence alone used to count.
    let forged = encode(&other.sign(SignatureHash::Sha1, value.as_bytes()).unwrap());
    let valid = encode(&key.sign(SignatureHash::Sha1, value.as_bytes()).unwrap());
    for (signature, expected) in [
        (valid.as_str(), Some(Some(super::skin_location("skin1")))),
        (forged.as_str(), None),
    ] {
        let state =
            super::verify_property(&value, Some(signature), std::slice::from_ref(&key.public));
        let textures = super::unpack(&value, state, &super::TEXTURE_URIS);
        assert_eq!(
            super::lookup(&textures, true, |_, _| super::Download::Ready),
            expected
        );
    }
}

/// A set naming only a cape (or only an elytra) resolves with no skin
/// URL: the caller falls back to the UUID-default body, and the cape
/// the set names still applies.
#[test]
fn a_cape_only_set_falls_back_to_the_default_body() {
    for textures in [
        super::Textures {
            cape: Some("https://textures.minecraft.net/texture/cape1".into()),
            signed: true,
            ..super::Textures::default()
        },
        super::Textures {
            elytra: Some("https://textures.minecraft.net/texture/elytra1".into()),
            signed: true,
            ..super::Textures::default()
        },
    ] {
        assert_eq!(
            super::lookup(&textures, true, |_, _| super::Download::Ready),
            Some(None)
        );
    }
    let cape_only = super::Textures {
        cape: Some("https://textures.minecraft.net/texture/cape1".into()),
        signed: true,
        ..super::Textures::default()
    };
    assert_eq!(super::cape(&cape_only), Some(super::cape_location("cape1")));
    // Still nothing while the cape itself is not downloaded.
    assert_eq!(
        super::lookup(&cape_only, true, |kind, _| {
            if kind == super::Kind::Cape {
                super::Download::Pending
            } else {
                super::Download::Ready
            }
        }),
        None
    );
}

/// A 1x1 PNG of `rgba`.
fn png(rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&rgba).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn resource_reload_replaces_pixels_and_drops_queued_old_generation_images() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let source = |color| {
        ResourceSource::indexed(std::collections::BTreeMap::from([(
            "assets/example/textures/player.png".into(),
            Resource::bytes(png(color)),
        )]))
    };
    let cache = std::env::temp_dir().join(format!(
        "horizon-resource-skin-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut downloads = super::Downloader::new(cache.clone());
    downloads.set_resource_root(source([255, 0, 0, 255]));
    downloads.resource("patch/player", "example", "player");
    assert_eq!(
        &downloads.image("patch/player").unwrap()[..4],
        [255, 0, 0, 255]
    );
    assert_eq!(downloads.ready.len(), 1);
    downloads.set_resource_root(source([0, 0, 255, 255]));
    assert!(downloads.image("patch/player").is_none());
    assert!(downloads.ready.is_empty());
    assert!(!downloads.queued.contains("patch/player"));
    downloads.resource("patch/player", "example", "player");
    let ready = downloads.take_ready();
    assert_eq!(ready.len(), 1);
    assert_eq!(&ready[0].1[..4], [0, 0, 255, 255]);
    assert!(
        !cache.exists(),
        "resource images never enter the URL download cache"
    );
}

/// A downloaded body reaches the disk cache only if it decodes; a broken
/// cached file is fetched again and replaced. A failed fetch writes nothing.
#[test]
fn the_texture_cache_holds_only_what_decodes() {
    let root = std::env::temp_dir().join(format!("horizon-test-skin-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let body = png([7, 8, 9, 255]);
    let file = root.join("ab").join("abcdef");
    let load = |fetched: Option<&[u8]>| {
        let fetched = fetched.map(<[u8]>::to_vec);
        super::Downloader::load_texture(
            &root,
            super::Kind::Elytra,
            "abcdef",
            "https://example/texture/abc.png",
            |_| fetched.clone(),
        )
    };
    assert_eq!(load(Some(&body)), Some(vec![7, 8, 9, 255]));
    assert_eq!(std::fs::read(&file).unwrap(), body);
    // From then on the cache answers; no fetch is needed.
    assert_eq!(load(None), Some(vec![7, 8, 9, 255]));
    // A broken file is fetched again and replaced, not kept.
    std::fs::write(&file, b"<html>not a png</html>").unwrap();
    assert_eq!(load(Some(&body)), Some(vec![7, 8, 9, 255]));
    assert_eq!(std::fs::read(&file).unwrap(), body);
    // A body that does not decode is not cached at all.
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(load(Some(b"<html>not a png</html>")), None);
    assert!(!file.exists());
}

fn wait_state(
    d: &mut super::Downloader,
    kind: super::Kind,
    url: &str,
    want: super::Download,
) -> super::Download {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let state = d.state(kind, url);
        if state == want || std::time::Instant::now() > deadline {
            return state;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A texture download that failed is tried again after the wait, instead of
/// pinning the player to the default skin for the rest of the session.
#[test]
#[ignore = "daily"]
fn a_failed_download_is_retried_after_the_wait() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let body = png([1, 2, 3, 4]);
    let served = std::sync::Arc::new(AtomicUsize::new(0));
    let count = served.clone();
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().take(2).enumerate() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            while reader.read_line(&mut String::new()).unwrap() > 2 {}
            count.fetch_add(1, Ordering::SeqCst);
            if i == 0 {
                stream
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
            } else {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
        }
    });
    let root = std::env::temp_dir().join(format!("horizon-test-skin-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut d = super::Downloader::new(root);
    let url = format!("{base}/texture/retry.png");
    assert_eq!(d.state(super::Kind::Elytra, &url), super::Download::Pending);
    assert_eq!(
        wait_state(&mut d, super::Kind::Elytra, &url, super::Download::Failed),
        super::Download::Failed
    );
    // Within the wait the failure stands: no request goes out.
    assert_eq!(d.state(super::Kind::Elytra, &url), super::Download::Failed);
    assert_eq!(served.load(Ordering::SeqCst), 1);
    // After it, the download is started again and takes the good answer.
    d.retry_after = std::time::Duration::ZERO;
    assert_eq!(d.state(super::Kind::Elytra, &url), super::Download::Pending);
    assert_eq!(
        wait_state(&mut d, super::Kind::Elytra, &url, super::Download::Ready),
        super::Download::Ready
    );
    assert_eq!(served.load(Ordering::SeqCst), 2);
}
