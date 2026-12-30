use super::*;

#[test]
fn better_grass_keeps_explicit_off_distinct_from_pack_default() {
    let mut s = Settings::default();
    assert_eq!(s.better_grass_mode(), BetterGrassMode::Auto);
    for mode in [
        BetterGrassMode::Off,
        BetterGrassMode::Fast,
        BetterGrassMode::Fancy,
        BetterGrassMode::Auto,
    ] {
        s.better_grass = mode;
        s.extras.better_grass = mode;
        let extras = crate::extras::Extras::parse(&s.extras.serialize());
        assert_eq!(extras.better_grass, mode);
    }
    assert!(!s.serialize().contains("horizonBetterGrass"));
}

#[test]
fn the_narrator_reads_its_status_and_the_voice_under_master() {
    let s = Settings::parse("narrator:2\nsoundCategory_master:0.5\nsoundCategory_voice:0.5\n");
    assert_eq!(s.narrator(), horizon_narrator::Status::Chat);
    assert_eq!(s.final_volume("voice"), 0.25);
    assert_eq!(s.final_volume("master"), 0.5);
    let mut s = s;
    s.set_narrator(horizon_narrator::Status::Off);
    assert_eq!(
        Settings::parse(&s.serialize()).narrator(),
        horizon_narrator::Status::Off
    );
}

/// `BottleItem.use` and `PotionItem` name their sounds `item.*` but play
/// them on NEUTRAL and BLOCKS. The name-family rule alone puts both on
/// PLAYER, so muting `soundCategory_player` would silence sounds vanilla
/// keeps audible.
#[test]
fn bottle_sounds_keep_their_vanilla_category() {
    assert_eq!(
        super::sound_source("minecraft:item.bottle.fill_dragonbreath"),
        6
    );
    assert_eq!(super::sound_source("item.bottle.fill_dragonbreath"), 6);
    assert_eq!(super::sound_source("minecraft:item.bottle.empty"), 4);
    assert_eq!(super::sound_source("item.bottle.empty"), 4);
    // Another `item.*` sound still follows the family rule.
    assert_eq!(super::sound_source("minecraft:item.trident.throw"), 7);
}

/// `Equippable.shearingSound` for a llama carpet is played by `Mob.playSound`
/// on the llama's NEUTRAL source, not on PLAYER like most `item.*` ids.
#[test]
fn llama_carpet_unequip_keeps_neutral_category() {
    assert_eq!(
        super::sound_source("minecraft:item.llama_carpet.unequip"),
        6
    );
    assert_eq!(super::sound_source("item.llama_carpet.unequip"), 6);
    assert_eq!(super::sound_source("minecraft:item.trident.throw"), 7);
}

/// These item id events play on SoundSource.BLOCKS in pinned vanilla 26.3.
#[test]
fn item_sounds_played_on_blocks_keep_their_category() {
    for event in [
        "item.honeycomb.wax_on",
        "item.bone_meal.use",
        "item.book.put",
        "item.book.page_turn",
    ] {
        assert_eq!(sound_source(event), 4, "{event}");
    }
    // An ordinary item event still follows the family rule.
    assert_eq!(sound_source("item.flintandsteel.use"), 7);
}

#[test]
fn firework_particle_sounds_use_ambient() {
    for suffix in [
        "blast",
        "blast_far",
        "large_blast",
        "large_blast_far",
        "twinkle",
        "twinkle_far",
    ] {
        let event = format!("minecraft:entity.firework_rocket.{suffix}");
        assert_eq!(SOUND_SOURCES[sound_source(&event)], "ambient", "{event}");
    }
    for event in [
        "entity.firework_rocket.launch",
        "entity.firework_rocket.shoot",
    ] {
        assert_eq!(SOUND_SOURCES[sound_source(event)], "neutral", "{event}");
    }
}

/// `Monster.getSoundSource`: the verified families and inherited common sounds.
#[test]
fn hostile_families_keep_their_sound_category() {
    for (event, source) in [
        ("entity.zombie.hurt", 5),
        // Frostbite extends Zombie (26.4).
        ("entity.frostbite.converted_to_zombie", 5),
        ("block.note_block.harp", 2),
        ("block.note_block.imitate.creeper", 2),
        ("block.note_block.trumpet_exposed", 2),
        ("entity.shulker_bullet.hit", 5),
        ("entity.shulker_bullet.hurt", 5),
        ("entity.shulker.ambient", 5),
        ("entity.hoglin.ambient", 5),
        ("entity.zoglin.ambient", 5),
        ("entity.creaking.ambient", 5),
        ("entity.piglin.ambient", 5),
        ("entity.piglin_brute.ambient", 5),
        ("entity.cow.hurt", 6),
        ("entity.ender_dragon.flap", 5),
        ("entity.ender_dragon.growl", 5),
        ("entity.ender_dragon.hurt", 5),
        ("block.stone.break", 4),
        ("entity.player.hurt", 7),
        ("entity.arrow.hit", 7),
        ("music_disc.13", 2),
        ("item.goat_horn.sound.0", 2),
        ("weather.rain", 3),
        ("ambient.cave", 8),
    ] {
        assert_eq!(sound_source(event), source, "{event}");
    }
    // Explicit sources still take precedence, including H331's arrow route.
    let mut audio =
        crate::audio::Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            Path::new("/nonexistent/h068-audio").to_path_buf(),
        ));
    audio.capture = Some(Vec::new());
    audio.play_on(6, "minecraft:entity.arrow.hit", Some([1.0; 3]), 1.0, 1.0);
    audio.play_on(4, "minecraft:entity.warden.hurt", Some([1.0; 3]), 1.0, 1.0);
    assert_eq!(
        audio
            .capture
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.source)
            .collect::<Vec<_>>(),
        [6, 4]
    );
    for family in [
        "bogged",
        "breeze",
        "endermite",
        "parched",
        "warden",
        "zombie_villager",
        "vex",
        "wither",
        "hostile",
    ] {
        for suffix in ["hurt", "death"] {
            for prefix in ["", "minecraft:"] {
                let event = format!("{prefix}entity.{family}.{suffix}");
                assert_eq!(sound_source(&event), 5, "{event}");
            }
        }
    }
}

#[test]
fn three_d_skin_layers_move_from_options_txt_to_the_extras_file() {
    // #8091 wrote the switch into options.txt; a player who had it on keeps
    // it, and the next options.txt is vanilla's again.
    let dir = std::env::temp_dir().join(format!(
        "horizon-skin-layers-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("options.txt"), "fov:0.5\nthreeDSkinLayers:true\n").unwrap();
    let s = Settings::load(&dir.join("options.txt"));
    assert!(s.extras.three_d_skin_layers);
    assert_eq!(s.fov, 90.0);
    assert!(!s.serialize().contains("threeDSkinLayers"));
    assert!(crate::extras::Extras::parse(&s.extras.serialize()).three_d_skin_layers);
    // Once horizon-extras.txt has its own line, a stale options.txt one is ignored.
    fs::write(dir.join(crate::extras::FILE), "threeDSkinLayers:false\n").unwrap();
    assert!(
        !Settings::load(&dir.join("options.txt"))
            .extras
            .three_d_skin_layers
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn quoted_better_grass_moves_from_options_txt_to_extras() {
    let dir = scratch("better-grass-migration");
    let options = dir.join("options.txt");
    fs::write(&options, "horizonBetterGrass:\"fast\"\nfov:0.5\n").unwrap();

    let loaded = Settings::load(&options);
    assert_eq!(loaded.better_grass_mode(), BetterGrassMode::Fast);
    assert_eq!(
        loaded.with_option("fov", "90").unwrap().better_grass_mode(),
        BetterGrassMode::Fast
    );

    loaded.save(&options);
    assert!(
        !fs::read_to_string(&options)
            .unwrap()
            .contains("horizonBetterGrass")
    );
    assert_eq!(
        crate::extras::Extras::parse(&fs::read_to_string(dir.join(crate::extras::FILE)).unwrap())
            .better_grass,
        BetterGrassMode::Fast
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn options_txt_is_saved_when_the_extras_file_cannot_be() {
    let dir = scratch("extras-save-failure");
    let options = dir.join("options.txt");
    fs::write(&options, "renderDistance:8\n").unwrap();
    fs::create_dir(dir.join(crate::extras::FILE)).unwrap();

    let mut settings = Settings::load(&options);
    settings.render_distance = 9;
    settings.save(&options);

    assert_eq!(Settings::load(&options).render_distance, 9);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_extras_save_keeps_legacy_better_grass_option() {
    let dir = scratch("better-grass-save-failure");
    let options = dir.join("options.txt");
    fs::write(&options, "horizonBetterGrass:\"off\"\n").unwrap();
    fs::create_dir(dir.join(crate::extras::FILE)).unwrap();

    let loaded = Settings::load(&options);
    loaded.save(&options);

    assert!(
        fs::read_to_string(&options)
            .unwrap()
            .contains("horizonBetterGrass:\"off\"")
    );
    let _ = fs::remove_dir_all(&dir);
}
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn options_txt_lists_only_vanillas_key_mappings() {
    // Options.keyMappings has the friends key, then social interactions; Horizon's emote key
    // (#10092 put it between them) is not in the file.
    let out = Settings::default().serialize();
    assert!(!out.contains("emote"), "{out}");
    assert!(
        out.contains("\nkey_key.friends:key.keyboard.o\nkey_key.otherPlayers:key.keyboard.p\n")
    );
    let mut s = Settings::default();
    s.keys.set("key.emote", "key.keyboard.g");
    assert!(!s.serialize().contains("emote"));
}

#[test]
fn the_emote_key_is_kept_in_the_extras_file() {
    let dir = scratch("emote-key");
    let options = dir.join("options.txt");
    // Untouched: no extras file is made for it.
    Settings::default().save(&options);
    assert!(!dir.join(crate::extras::FILE).exists());
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.b"
    );
    // Rebound in Controls: saved to horizon-extras.txt, and options.txt stays vanilla's.
    let mut s = Settings::load(&options);
    s.keys.set("key.emote", "key.keyboard.g");
    s.save(&options);
    assert!(!fs::read_to_string(&options).unwrap().contains("emote"));
    let extras = fs::read_to_string(dir.join(crate::extras::FILE)).unwrap();
    assert!(
        extras.lines().any(|l| l == "emoteKey:key.keyboard.g"),
        "{extras}"
    );
    let back = Settings::load(&options);
    assert_eq!(back.keys.get("key.emote"), "key.keyboard.g");
    // horizon-ctl options-set rebuilds from options.txt text and keeps it.
    assert_eq!(
        back.with_option("fov", "90").unwrap().keys.get("key.emote"),
        "key.keyboard.g"
    );
    // Reset to B and back to the default: the file says so.
    let mut s = back;
    s.keys.set(
        "key.emote",
        crate::keybinds::KeyBinds::default_of("key.emote"),
    );
    s.save(&options);
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.b"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_emote_key_moves_from_options_txt_to_the_extras_file() {
    // #10092 wrote `key_key.emote` into options.txt; a rebound key is kept, the next
    // options.txt is vanilla's again.
    let dir = scratch("emote-key-move");
    let options = dir.join("options.txt");
    fs::write(
        &options,
        "version:4000\nfov:0.5\nkey_key.emote:key.keyboard.h\nkey_key.jump:key.keyboard.j\n",
    )
    .unwrap();
    let s = Settings::load(&options);
    assert_eq!(s.keys.get("key.emote"), "key.keyboard.h");
    assert_eq!(s.keys.get("key.jump"), "key.keyboard.j");
    s.save(&options);
    assert!(!fs::read_to_string(&options).unwrap().contains("emote"));
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.h"
    );
    // Once horizon-extras.txt has its own line, a stale options.txt one is ignored.
    fs::write(dir.join(crate::extras::FILE), "emoteKey:key.keyboard.k\n").unwrap();
    fs::write(&options, "version:4000\nkey_key.emote:key.keyboard.h\n").unwrap();
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.k"
    );
    // A value that is no key is not adopted; an unbound emote key is.
    fs::remove_file(dir.join(crate::extras::FILE)).unwrap();
    fs::write(&options, "version:4000\nkey_key.emote:banana\n").unwrap();
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.b"
    );
    fs::write(
        &options,
        "version:4000\nkey_key.emote:key.keyboard.unknown\n",
    )
    .unwrap();
    assert_eq!(
        Settings::load(&options).keys.get("key.emote"),
        "key.keyboard.unknown"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_option_set_keeps_horizon_files() {
    let mut s = Settings::parse("fov:70\n");
    s.mods.enabled.insert("zoom".into());
    s.extras.minimap = true;
    s.horizon.fog = !s.horizon.fog;
    s.controller.vibration = !s.controller.vibration;
    let set = s.with_option("fov", "90").unwrap();
    assert_eq!(set.fov, 90.0);
    assert_eq!(set.mods, s.mods);
    assert_eq!(set.extras, s.extras);
    assert_eq!(set.horizon, s.horizon);
    assert_eq!(set.controller, s.controller);
    assert!(s.with_option("fov", "200").is_err());
}
#[test]
fn gui_scale_survives_temporary_small_framebuffer() {
    for requested in [0, 1, 2, 6] {
        let settings = Settings::parse(&format!("guiScale:{requested}\n"));
        // Hyprland's initial surface can be smaller than the fullscreen one.
        for (framebuffer, maximum) in [([715, 860], 2), ([3400, 1913], 7)] {
            let effective = crate::window::calculate_scale(
                framebuffer,
                settings.gui_scale as i32,
                settings.force_unicode,
            );
            assert_eq!(
                effective,
                if requested == 0 {
                    maximum
                } else {
                    (requested as i32).min(maximum)
                }
            );
            let saved = Settings::parse(&settings.serialize());
            assert_eq!(saved.gui_scale, requested);
        }
    }
}

/// The High Contrast option is the pack: the Resource Packs screen's commit
/// keeps the two in step in both directions, so Accessibility never reads
/// on while the pack's textures are not loaded (or the other way round).
#[test]
fn the_high_contrast_option_follows_the_pack_list() {
    let mut s = Settings {
        high_contrast: true,
        resource_packs: vec!["vanilla".into(), "high_contrast".into()],
        ..Settings::default()
    };
    s.set_resource_packs(vec!["vanilla".into()]);
    assert!(!s.high_contrast);
    assert_eq!(s.resource_packs, ["vanilla"]);
    s.set_resource_packs(vec!["vanilla".into(), "high_contrast".into()]);
    assert!(s.high_contrast);
    let saved = Settings::parse(&s.serialize());
    assert!(saved.high_contrast);

    // The option drives the pack, as the Accessibility switch does.
    let mut s = Settings {
        high_contrast: true,
        ..Settings::default()
    };
    assert!(s.sync_high_contrast_pack());
    assert_eq!(s.resource_packs, ["high_contrast"]);
    s.high_contrast = false;
    assert!(s.sync_high_contrast_pack());
    assert!(s.resource_packs.is_empty());
    assert!(!s.sync_high_contrast_pack());
}

#[test]
fn with_option_keeps_runtime_only_state() {
    let s = Settings {
        startup_api: crate::graphics::GraphicsApi::Vulkan,
        fullbright_held: true,
        running_pack: Some("shiny".into()),
        leaf_culling_support: Some(crate::resource_source::LeafCullingSupport::Compatible),
        ..Settings::default()
    };
    let next = s.with_option("chatColors", "false").unwrap();
    assert!(!next.chat_colors);
    assert_eq!(next.startup_api, crate::graphics::GraphicsApi::Vulkan);
    assert!(next.fullbright_held);
    assert_eq!(next.running_pack.as_deref(), Some("shiny"));
    assert_eq!(next.leaf_culling_support, s.leaf_culling_support);
}

/// A scaled slider's step survives a save: the typed `f32` (`step / k`) must
/// be snapped before writing, or the validator's truncation drops a step
/// whenever the `f32` sits just below the exact decimal (`0.35f32 * 20` is
/// `6.9999…` and used to save back as `0.30`).
#[test]
fn scaled_slider_steps_survive_a_save() {
    for step in 0..=40 {
        let s = Settings {
            chunk_fade: step as f32 / 20.0,
            ..Settings::default()
        };
        let back = Settings::parse(&s.serialize());
        assert_eq!(back.chunk_fade, s.chunk_fade, "chunk fade step {step}");
    }
    for step in 5..=100 {
        let s = Settings {
            notification_display_time: step as f32 / 10.0,
            ..Settings::default()
        };
        let back = Settings::parse(&s.serialize());
        assert_eq!(
            back.notification_display_time, s.notification_display_time,
            "notification step {step}"
        );
    }
    for step in 2..=20 {
        let s = Settings {
            entity_distance: step as f32 / 4.0,
            ..Settings::default()
        };
        let back = Settings::parse(&s.serialize());
        assert_eq!(
            back.entity_distance, s.entity_distance,
            "entity step {step}"
        );
    }
}

#[test]
fn round_trips_vanilla_options_txt() {
    let text = "version:4000\nfov:0.5\nrenderDistance:16\nmaxFps:260\nrenderClouds:\"fast\"\nkey_key.jump:key.keyboard.j\nsoundCategory_music:0.25\nresourcePacks:[\"vanilla\",\"file/x.zip\"]\nlang:fr_fr\nsomeFutureOption:42\n";
    let s = Settings::parse(text);
    assert_eq!(s.fov, 90.0);
    assert_eq!(s.render_distance, 16);
    assert_eq!(s.max_fps, 260);
    assert_eq!(s.clouds, "fast");
    assert_eq!(s.keys.get("key.jump"), "key.keyboard.j");
    assert_eq!(s.volume("music"), 0.25);
    assert_eq!(s.resource_packs, ["vanilla", "file/x.zip"]);
    assert_eq!(s.language, "fr_fr");
    let out = s.serialize();
    assert!(out.starts_with("version:"));
    assert!(out.contains("\nkey_key.jump:key.keyboard.j\n"));
    // Options.save writes only the options it knows.
    assert!(!out.contains("someFutureOption"));
    assert!(out.contains("\nrenderClouds:\"fast\"\n"));
    let again = Settings::parse(&out);
    assert_eq!(again.fov, 90.0);
    assert_eq!(again.keys.get("key.jump"), "key.keyboard.j");
}
#[test]
fn client_information_maps_the_stored_main_hand() {
    // The Skin Customization option is stored by name; ClientInformation
    // sends HumanoidArm (LEFT = 0, RIGHT = 1).
    for (stored, arm) in [("left", 0), ("right", 1)] {
        let s = Settings::parse(&format!("mainHand:{stored}\n"));
        assert_eq!(s.client_information(10).main_hand, arm);
        assert!(s.serialize().contains(&format!("mainHand:\"{stored}\"")));
    }
    assert_eq!(Settings::default().client_information(10).main_hand, 1);
}
#[test]
fn no_options_txt_paces_frames_like_an_empty_one() {
    let (fresh, empty) = (Settings::default(), Settings::parse(""));
    assert_eq!(fresh.max_fps, 120);
    assert_eq!(fresh.max_fps, empty.max_fps);
    assert_eq!(fresh.vsync, empty.vsync);
    assert_eq!(fresh.inactivity_fps_limit, empty.inactivity_fps_limit);
    assert_eq!(fresh.render_distance, empty.render_distance);
    assert_eq!(fresh.simulation_distance, empty.simulation_distance);
}
#[test]
fn subtitle_options() {
    let s = Settings::parse("showSubtitles:true\nnotificationDisplayTime:2.5\n");
    assert!(s.show_subtitles);
    assert_eq!(s.notification_display_time, 2.5);
    let again = Settings::parse(&s.serialize());
    assert!(again.show_subtitles);
    assert_eq!(again.notification_display_time, 2.5);
    let d = Settings::parse("");
    assert!(!d.show_subtitles);
    assert_eq!(d.notification_display_time, 1.0);
    // Codec.doubleRange(0.5, 10.0) rejects other values; the default stays.
    assert_eq!(
        Settings::parse("notificationDisplayTime:50\n").notification_display_time,
        1.0
    );
}
#[test]
fn sound_device_option() {
    let s = Settings::parse("soundDevice:\"Headphones\"\n");
    assert_eq!(s.sound_device, "Headphones");
    let serialized = s.serialize();
    assert!(serialized.contains("soundDevice:\"Headphones\""));
    let again = Settings::parse(&serialized);
    assert_eq!(again.sound_device, "Headphones");
    let empty = Settings::parse("");
    assert_eq!(empty.sound_device, "");
}
#[test]
fn options_txt_carries_the_graphics_api_and_the_launchers_graphics_file_wins_at_startup() {
    use crate::graphics::GraphicsApi;
    let version = horizon_world::DATA_VERSION;

    // `Options.preferredGraphicsBackend`: written and read back through options.txt.
    for (stored, expected_api) in [
        ("opengl", GraphicsApi::OpenGl),
        ("vulkan", GraphicsApi::Vulkan),
        ("default", GraphicsApi::Auto),
    ] {
        let text = format!("version:{version}\npreferredGraphicsBackend:{stored}\n");
        let s = Settings::parse(&text);
        assert_eq!(s.horizon.api, expected_api, "{stored} is read back");
        assert_eq!(
            s.startup_api, expected_api,
            "{stored} is what it started with"
        );

        let written = Settings::parse(&s.serialize());
        assert_eq!(
            written.file.name("preferredGraphicsBackend"),
            stored,
            "options.txt stores vanilla's name for {stored}"
        );
        assert_eq!(written.horizon.api, expected_api);
    }

    // Horizon's own page can also pick DirectX 12, which vanilla's option has no name for.
    let mut s = Settings::default();
    s.horizon.api = GraphicsApi::Dx12;
    assert_eq!(
        Settings::parse(&s.serialize())
            .file
            .name("preferredGraphicsBackend"),
        "default"
    );

    // A change made through the option keeps the typed field with the file.
    s.horizon.api = GraphicsApi::OpenGl;
    s.file.set_name("preferredGraphicsBackend", "opengl");
    assert_eq!(
        Settings::parse(&s.serialize()).horizon.api,
        GraphicsApi::OpenGl
    );
    let updated = s.with_option("preferredGraphicsBackend", "vulkan").unwrap();
    assert_eq!(updated.horizon.api, GraphicsApi::Vulkan);

    // At startup the launcher's `graphicsApi` picks the API; `auto` leaves it to options.txt.
    let dir = std::env::temp_dir().join(format!("horizon-graphics-api-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let options = dir.join("options.txt");
    fs::write(
        &options,
        format!("version:{version}\npreferredGraphicsBackend:opengl\n"),
    )
    .unwrap();
    fs::write(
        dir.join(crate::graphics::FILE),
        "graphicsApi:auto\nwatchdogApi:vulkan\n",
    )
    .unwrap();
    let loaded = Settings::load(&options);
    assert_eq!(loaded.horizon.api, GraphicsApi::OpenGl);
    assert_eq!(loaded.horizon.effective_api(), GraphicsApi::OpenGl);
    assert_eq!(loaded.startup_api, GraphicsApi::OpenGl);
    fs::write(dir.join(crate::graphics::FILE), "graphicsApi:vulkan\n").unwrap();
    let loaded = Settings::load(&options);
    assert_eq!(loaded.horizon.api, GraphicsApi::Vulkan);
    assert_eq!(loaded.startup_api, GraphicsApi::Vulkan);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blocks_category_covers_explosions_fence_gates_and_redstone() {
    let blocks = super::SOUND_SOURCES
        .iter()
        .position(|&name| name == "block")
        .unwrap();
    for event in [
        "entity.generic.explode",
        "minecraft:entity.generic.explode",
        "block.fence_gate.open",
        "minecraft:block.fence_gate.close",
        "block.cherry_wood_fence_gate.open",
        "block.lever.click",
        "block.stone_button.click_on",
        "block.comparator.click",
        "block.piston.extend",
        "block.redstone_torch.burnout",
    ] {
        assert_eq!(sound_source(event), blocks, "{event}");
    }
    // Explicit Blocks source keeps custom event IDs on the Blocks slider.
    let mut audio =
        crate::audio::Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            Path::new("/nonexistent/sp39-audio").to_path_buf(),
        ));
    audio.capture = Some(Vec::new());
    audio.play_on(blocks, "gates:custom.open", Some([1.0; 3]), 1.0, 1.0);
    assert_eq!(
        audio.capture.as_ref().unwrap().first().map(|s| s.source),
        Some(blocks)
    );
}
