#[test]
#[ignore = "daily"]
fn generated_fire_matches_dispatch() {
    use super::super::{Game, Options};
    use mod_api::{ClientHost, Flow, Hooks, ModEntry};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Listener(usize, Arc<Mutex<Vec<usize>>>);
    #[mod_api::horizon_mod]
    impl Hooks for Listener {
        fn block_highlight(
            &self,
            _: &dyn ClientHost,
            _: &mut mod_api::BlockHighlightEvent,
        ) -> Flow {
            self.1.lock().unwrap().push(self.0);
            if self.0 == 1 {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
        fn screen_exclusion_areas(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::ScreenExclusionAreasEvent<'_>,
        ) {
            self.1.lock().unwrap().push(self.0);
            event.areas.push([self.0 as f32, 0.0, 0.0, 0.0]);
        }
        fn movement_input(&self, _: &dyn ClientHost, event: &mut mod_api::MovementInputEvent) {
            self.1.lock().unwrap().push(self.0);
            event.forward += self.0 as f32;
        }
    }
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
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::IntegratedServer;
    let game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    let trace = Arc::new(Mutex::new(Vec::new()));
    let mods = (0..3)
        .map(|i| ModEntry::new("listener", Box::new(Listener(i, trace.clone()))))
        .collect::<Vec<_>>();
    mod_platform::testing::with_mods(mods.into(), || {
        let run = |fire: bool| {
            trace.lock().unwrap().clear();
            let mut canceled = false;
            if fire {
                game.fire_block_highlight([1, 2, 3], super::BlockStateId(7), 0.5, &mut canceled);
            } else {
                mod_api::dispatch_block_highlight(
                    &game,
                    [1, 2, 3],
                    crate::game::api_values::TryIntoApi::try_into_api(&super::BlockStateId(7))
                        .unwrap(),
                    0.5,
                    &mut canceled,
                );
            }
            let cancel_trace = trace.lock().unwrap().clone();
            trace.lock().unwrap().clear();
            let view = super::ObservedScreen {
                id: "inventory",
                overlay: false,
                menu: None,
                title: None,
                rect: [0.0; 4],
                slots: 0,
                mouse: [0.0; 2],
                partial_tick: 0.0,
            };
            let mut areas = Vec::new();
            if fire {
                game.fire_screen_exclusion_areas(&view.view(), &mut areas);
            } else {
                mod_api::dispatch_screen_exclusion_areas(&game, &view.view(), &mut areas);
            }
            let collect_trace = trace.lock().unwrap().clone();
            trace.lock().unwrap().clear();
            let forward = game.movement_dispatch_fixture(fire);
            (
                canceled,
                cancel_trace,
                areas,
                collect_trace,
                forward,
                trace.lock().unwrap().clone(),
            )
        };
        let old = run(false);
        assert!(old.0);
        assert_eq!(old.1, [0, 1]);
        assert_eq!(old.3, [0, 1, 2]);
        assert_eq!(old.4, 4.0);
        assert_eq!(old, run(true));
    });
}

/// With no window to lay a screen out in there is no slot under the pointer.
#[test]
#[ignore = "daily"]
fn no_item_is_hovered_without_a_window() {
    use super::super::{Game, Options};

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
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    assert_eq!(game.screen_hovered_item(), None);
    assert_eq!(game.screen_hovered_stack(), None);
}

/// A mod's own screen opens only over the world, never over another
/// screen, an overlay (the title screen, a book, loading, no window) or
/// another mod's; opening it again is a no-op.
#[test]
fn a_mod_screen_opens_only_over_unblocked_playing_or_title() {
    use super::{Screen, mod_screen_opens};
    assert_eq!(mod_screen_opens(Screen::Playing, false, None, "a"), None);
    assert_eq!(
        mod_screen_opens(Screen::Playing, true, None, "a"),
        Some(false)
    );
    for other in [
        Screen::Paused,
        Screen::Inventory,
        Screen::Chat,
        Screen::Options,
    ] {
        assert_eq!(mod_screen_opens(other, false, None, "a"), Some(false));
    }
    assert_eq!(
        mod_screen_opens(Screen::Mod, false, Some("a"), "a"),
        Some(true)
    );
    assert_eq!(
        mod_screen_opens(Screen::Mod, false, Some("b"), "a"),
        Some(false)
    );
}

/// A mod screen's pointer motion counts only while grabbed, adds up from
/// the screen's opening, and the grab ends with any change of screen.
#[test]
fn a_mod_screen_counts_grabbed_motion_from_its_opening() {
    use super::{ModScreenPointer, Screen};
    let mut pointer = ModScreenPointer::default();
    pointer.screen_changed(Screen::Mod);
    pointer.moved(5.0, 5.0);
    assert_eq!(
        pointer.motion(),
        [0.0, 0.0],
        "a free pointer moves the cursor"
    );
    pointer.grab = true;
    pointer.moved(3.0, -2.0);
    pointer.moved(1.5, 4.0);
    assert_eq!(pointer.motion(), [4.5, 2.0]);
    pointer.screen_changed(Screen::Inventory);
    assert!(!pointer.grab);
    assert_eq!(pointer.motion(), [4.5, 2.0], "kept until a screen opens");
    pointer.screen_changed(Screen::Mod);
    assert_eq!(pointer.motion(), [0.0, 0.0]);
}

/// The focus coming back grabs the pointer in the world, and on a mod's
/// screen only while its mod asks for the grab.
#[test]
fn refocus_regrabs_the_world_and_a_grabbing_mod_screen() {
    use super::{Screen, refocus_regrabs};
    assert!(refocus_regrabs(true, Screen::Playing, false));
    assert!(refocus_regrabs(true, Screen::Mod, true));
    assert!(!refocus_regrabs(true, Screen::Mod, false));
    assert!(!refocus_regrabs(true, Screen::Inventory, true));
    assert!(!refocus_regrabs(false, Screen::Mod, true));
}

/// The characters a `ScreenEvent.CharacterTyped.Pre` sees are the
/// printable ones of a text: a cancelled one leaves that text and a
/// control character (a key, not text) is never offered a hook.
#[test]
fn typed_text_keeps_control_characters_and_drops_cancelled_ones() {
    let mut offered = Vec::new();
    let left = super::screen_text_hooked("a\u{7f}b\u{1b}c", |c| {
        offered.push(c);
        c == 'b'
    });
    assert_eq!(offered, ['a', 'b', 'c']);
    assert_eq!(left.as_deref(), Some("a\u{7f}\u{1b}c"));
    // Every printable character cancelled: no text is left to type.
    assert_eq!(super::screen_text_hooked("ab", |_| true), None);
    // Nothing to offer: an empty text stays empty and keys alone stay whole.
    assert_eq!(super::screen_text_hooked("", |_| true).as_deref(), Some(""));
    assert_eq!(
        super::screen_text_hooked("\u{7f}\t", |_| true).as_deref(),
        Some("\u{7f}\t")
    );
    // What no hook cancels is handed back as it came in.
    assert_eq!(
        super::screen_text_hooked("hello", |_| false).as_deref(),
        Some("hello")
    );
}

/// The window's key path: only a key's printable characters go on to the
/// hook and the text box.
#[test]
fn a_key_offers_only_its_printable_characters() {
    // Backspace, Escape and the like are keys, not text.
    assert_eq!(super::chars_to_type("a\u{7f}\u{1b}b", true), "ab");
    // Nothing typed: nothing to hand over.
    assert_eq!(super::chars_to_type("", true), "");
    // Ctrl+A is a shortcut: its `a` reaches no hook and no box.
    assert_eq!(super::chars_to_type("a", false), "");
}

/// A mod's camera replaces vanilla's value by value; one that isn't finite keeps vanilla's.
#[test]
fn a_mod_camera_replaces_each_finite_value() {
    use super::posed_camera;
    let vanilla = (glam::DVec3::new(1.0, 2.0, 3.0), 10.0, 20.0);
    assert_eq!(
        posed_camera(vanilla, [-40.5, 90.0, 1e7], 270.0, -35.0),
        (glam::DVec3::new(-40.5, 90.0, 1e7), 270.0, -35.0)
    );
    assert_eq!(
        posed_camera(
            vanilla,
            [f64::NAN, 5.0, f64::INFINITY],
            f32::NAN,
            f32::NEG_INFINITY
        ),
        (glam::DVec3::new(1.0, 5.0, 3.0), 10.0, 20.0)
    );
}

/// A mod's roll is kept within a turn, however far it turns (no shake bound, no Distortion
/// Effects scale), and one that isn't finite is none.
#[test]
fn a_mod_camera_roll_is_kept_unless_it_isnt_finite() {
    use super::posed_roll;
    for roll in [0.0, 22.5, -22.5, 90.0, -180.0, 359.5] {
        assert_eq!(posed_roll(roll), roll);
    }
    // Whole turns go, keeping the sign of what is left; no roll is +0.
    assert_eq!(posed_roll(382.5), 22.5);
    assert_eq!(posed_roll(-382.5), -22.5);
    assert_eq!(posed_roll(1_000_000_000.0), 1_000_000_000.0 % 360.0);
    assert!(posed_roll(1_000_000_000.0).abs() < 360.0);
    for roll in [
        720.0,
        -720.0,
        -0.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        assert_eq!(posed_roll(roll).to_bits(), 0.0f32.to_bits(), "{roll}");
    }
}

/// A shake is scaled by Distortion Effects, bounded on each axis, and a
/// value that isn't finite is none.
#[test]
fn a_shake_is_scaled_and_bounded() {
    use super::{Shake, bounded_shake, shake_pose};
    let shake = Shake {
        pitch: 4.0,
        yaw: -30.0,
        roll: f32::NAN,
        offset: [0.2, 2.0, f32::INFINITY],
    };
    assert_eq!(
        bounded_shake(shake, 1.0),
        Shake {
            pitch: 4.0,
            yaw: -10.0,
            roll: 0.0,
            offset: [0.2, 0.5, 0.0],
        }
    );
    assert_eq!(bounded_shake(shake, 0.5).pitch, 2.0);
    assert_eq!(bounded_shake(shake, 0.0), Shake::default());
    assert_eq!(shake_pose(Shake::default()), glam::Mat4::IDENTITY);
}

/// A mod's shader values that aren't finite read as 0.
#[test]
fn shader_params_that_arent_finite_read_as_zero() {
    let mut params = [[1.0; 4]; 8];
    params[0] = [f32::NAN, 2.0, f32::INFINITY, -3.0];
    let out = super::finite_params(params);
    assert_eq!(out[0], [0.0, 2.0, 0.0, -3.0]);
    assert_eq!(out[7], [1.0; 4]);
}

/// A client mod's sound needs a namespaced event, finite values and a
/// start a minute away at most.
#[test]
fn a_local_sound_is_checked() {
    use super::local_sound_ok;
    use mod_api::{SoundPlay, SoundSource};
    let at = |id| SoundPlay::at(id, SoundSource::Hostile, [0.5, 64.0, 0.5]);
    assert!(local_sound_ok(
        &at("ironfall:boom_far").with_volume(8.0),
        140
    ));
    assert!(local_sound_ok(&at("minecraft:entity.generic.explode"), 0));
    assert!(local_sound_ok(
        &SoundPlay::ui("minecraft:ui.button.click"),
        1200
    ));
    assert!(!local_sound_ok(&at("boom"), 0));
    assert!(!local_sound_ok(&at("ironfall:"), 0));
    assert!(!local_sound_ok(&at("Ironfall:Boom"), 0));
    let nowhere = SoundPlay::at("ironfall:boom", SoundSource::Hostile, [f64::NAN, 0.0, 0.0]);
    assert!(!local_sound_ok(&nowhere, 0));
    assert!(!local_sound_ok(&at("ironfall:boom").with_volume(-1.0), 0));
    assert!(!local_sound_ok(
        &at("ironfall:boom").with_pitch(f32::NAN),
        0
    ));
    assert!(!local_sound_ok(&at("ironfall:boom").looping(-1), 0));
    assert!(!local_sound_ok(&at("ironfall:boom"), 1201));
}

/// `native_play_sound` takes vanilla's and mods' sound ids, nothing else.
#[test]
fn sound_ids_are_identifiers() {
    for id in [
        "minecraft:block.note_block.harp",
        "mymod:machine/hum",
        "my_mod.x-1:a",
    ] {
        assert!(super::sound_id(id), "{id}");
    }
    for id in [
        "",
        "hum",
        ":hum",
        "mymod:",
        "MyMod:hum",
        "mymod:Hum",
        "my/mod:hum",
        "a:b c",
    ] {
        assert!(!super::sound_id(id), "{id}");
    }
}

/// A mod's property write: none for a key or value the block lacks, the
/// state itself when it already has the value, else the new state.
#[test]
fn with_property_finds_the_state() {
    let facts = br#"{"defaults":{"minecraft:air":0,"test:crop":1},"states":[
        ["air",true,false,"","minecraft:air"],
        ["crop0",false,false,"",{"id":"test:crop","properties":{"age":"0"}}],
        ["crop1",false,false,"",{"id":"test:crop","properties":{"age":"1"}}]
    ]}"#;
    let registry = horizon_world::registry::BlockRegistry::from_facts_json(&facts[..]).unwrap();
    let (age0, age1) = (BlockStateId(1), BlockStateId(2));
    assert_eq!(
        super::with_property(&registry, age0, "age", "0"),
        Some(age0)
    );
    assert_eq!(
        super::with_property(&registry, age0, "age", "1"),
        Some(age1)
    );
    assert_eq!(super::with_property(&registry, age0, "age", "9"), None);
    assert_eq!(super::with_property(&registry, age0, "lit", "true"), None);
    // What both property setters write: nothing (false) when the
    // property already has the value, as `Level.setBlock`.
    assert_eq!(super::property_change(&registry, age0, "age", "0"), None);
    assert_eq!(
        super::property_change(&registry, age0, "age", "1"),
        Some(age1)
    );
    assert_eq!(super::property_change(&registry, age0, "age", "9"), None);
    assert_eq!(super::property_change(&registry, age0, "lit", "true"), None);
}

/// The state a mod block is placed in is built from its own default state
/// and one of its properties, its declared ones (`state_properties` in its
/// block file) included, and keeps the properties it already had.
#[test]
fn a_placement_state_is_built_from_a_blocks_own_properties() {
    let facts = br#"{"defaults":{"minecraft:air":0,"test:pipe":1},"states":[
        ["air",true,false,"","minecraft:air"],
        ["north_gas",false,false,"",{"id":"test:pipe","properties":{"carries":"gas","facing":"north"}}],
        ["east_gas",false,false,"",{"id":"test:pipe","properties":{"carries":"gas","facing":"east"}}],
        ["north_items",false,false,"",{"id":"test:pipe","properties":{"carries":"items","facing":"north"}}],
        ["east_items",false,false,"",{"id":"test:pipe","properties":{"carries":"items","facing":"east"}}]
    ]}"#;
    let registry = horizon_world::registry::BlockRegistry::from_facts_json(&facts[..]).unwrap();
    let (north_gas, east_gas, east_items) = (BlockStateId(1), BlockStateId(2), BlockStateId(4));
    // The declared property changes, and `carries` stays as it was.
    assert_eq!(
        super::with_property(&registry, north_gas, "facing", "east"),
        Some(east_gas)
    );
    assert_eq!(
        super::with_property(&registry, east_gas, "carries", "items"),
        Some(east_items)
    );
    // A value the property does not have builds nothing.
    assert_eq!(
        super::with_property(&registry, east_gas, "facing", "up"),
        None
    );
}
/// `state_property` (what `LevelHost::state_property` on `GameLevel` and `HitLevel` reads):
/// a known state's property, `None` for a property it doesn't have and for an unknown state.
#[test]
fn state_property_reads_the_registry() {
    let facts = br#"{"defaults":{"minecraft:air":0,"test:pipe":1},"states":[
        ["air",true,false,"","minecraft:air"],
        ["north_gas",false,false,"",{"id":"test:pipe","properties":{"carries":"gas","facing":"north"}}]
    ]}"#;
    let registry = horizon_world::registry::BlockRegistry::from_facts_json(&facts[..]).unwrap();
    let (north_gas, unknown) = (BlockStateId(1), BlockStateId(99));
    assert_eq!(
        super::state_property(&registry, north_gas, "facing"),
        Some("north")
    );
    assert_eq!(super::state_property(&registry, north_gas, "missing"), None);
    assert_eq!(super::state_property(&registry, unknown, "facing"), None);
}
/// A data packet for an old window leaves the open mod screen alone.
#[test]
fn mod_screen_data_is_its_windows_only() {
    let mut s = super::OpenNativeScreen {
        layout_revision: 0,
        key: (0, 0, 0),
        window: 4,
        block_origin: None,
        block: Some("gtmod:machine".into()),
        screen: mod_api::Screen::default(),
        equipment: [None; 2],
        slot_icons: Vec::new(),
        data: Vec::new(),
        extra: None,
    };
    assert!(s.set_data(4, 1, 7));
    assert!(!s.set_data(3, 1, 99));
    assert_eq!(s.data, [0, 7]);
}
/// A data slot keeps the i32 `horizon:menu_data` sent, outside a short,
/// when that value's `ContainerSetData` short follows; a short that is
/// another value's replaces it.
#[test]
fn mod_screen_data_keeps_a_value_outside_the_short() {
    let mut s = super::OpenNativeScreen {
        layout_revision: 0,
        key: (0, 0, 0),
        window: 4,
        block_origin: None,
        block: Some("gtmod:machine".into()),
        screen: mod_api::Screen::default(),
        equipment: [None; 2],
        slot_icons: Vec::new(),
        data: Vec::new(),
        extra: None,
    };
    assert!(s.set_data(4, 0, 100_000));
    assert!(s.set_data(4, 2, i32::MIN));
    assert!(s.set_short(4, 0, 100_000_i32 as i16));
    assert!(s.set_short(4, 2, 0));
    assert_eq!(
        s.data,
        [100_000, 0, i32::MIN],
        "each short is its whole value's"
    );
    assert!(s.set_short(4, 0, 7));
    assert!(s.set_short(4, 1, -5));
    assert!(!s.set_short(3, 2, 9), "another window's");
    assert_eq!(s.data, [7, -5, i32::MIN]);
}

#[test]
fn native_breathing_stays_hookable() {
    for (source, name, end) in [
        (
            include_str!("../living_breathe.rs"),
            "native_living_breathe",
            "\n    }",
        ),
        (
            include_str!("../../../breathing.rs"),
            "native_living_drown",
            "\n}",
        ),
    ] {
        let source = source.replace("\r\n", "\n");
        let hook = source.find(&format!("fn {name}(")).unwrap();
        let start = source[..hook].rfind("///").unwrap();
        let body = &source[start..hook + source[hook..].find(end).unwrap()];
        assert!(body.contains("#[inline(never)]"));
        for line in body.lines() {
            assert!(!line.contains("cfg"), "a cfg in {name}: {line}");
            for mac in ["!(", "![", "! {", "!{"] {
                assert!(!line.contains(mac), "a macro in {name}: {line}");
            }
        }
    }
}

#[test]
fn native_loot_kinds_stay_hookable() {
    let source = include_str!("../../../../../horizon-world/src/loot.rs").replace("\r\n", "\n");
    for hook in [
        "pub fn native_invoke_loot_function(",
        "pub fn native_invoke_loot_condition(",
    ] {
        let at = source
            .find(hook)
            .unwrap_or_else(|| panic!("{hook} not found"));
        let start = source[..at].rfind("///").unwrap();
        let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
        for line in body.lines() {
            assert!(!line.contains("cfg"), "a cfg in a loot hook point: {line}");
            for mac in ["!(", "![", "! {", "!{"] {
                assert!(!line.contains(mac), "a macro in a loot hook point: {line}");
            }
        }
    }
}

#[test]
fn native_ingredient_stays_hookable() {
    let source = include_str!("../../../crafting/native_hooks.rs").replace("\r\n", "\n");
    let at = source.find("pub fn native_ingredient(").unwrap();
    let start = source[..at].rfind("///").unwrap();
    let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
    for line in body.lines() {
        assert!(
            !line.contains("cfg"),
            "a cfg in the ingredient hook: {line}"
        );
        for mac in ["!(", "![", "! {", "!{"] {
            assert!(!line.contains(mac), "a macro: {line}");
        }
    }
}

#[test]
fn loot_table_load_stays_hookable() {
    let source = include_str!("../../../../../horizon-world/src/loot.rs").replace("\r\n", "\n");
    // From its doc comment's last line, so an attribute above it counts.
    let hook = source.find("pub fn native_loot_table_load(").unwrap();
    let start = source[..hook].rfind("///").unwrap();
    let end = source[start..]
        .find("\n}\n")
        .or_else(|| source[start..].find("\r\n}\r\n"))
        .unwrap();
    let body = &source[start..start + end];
    for line in body.lines() {
        assert!(
            !line.contains("cfg"),
            "a cfg in the loot hook point: {line}"
        );
        for mac in ["!(", "![", "! {", "!{"] {
            assert!(
                !line.contains(mac),
                "a macro in the loot hook point: {line}"
            );
        }
    }
}

#[test]
fn lifecycle_source_stays_hookable() {
    let source = include_str!("../../modding/native_lifecycle.rs");
    let code = source.split("#[cfg(test)]").next().unwrap_or_default();
    for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
        assert!(!line.contains("cfg"), "a cfg in lifecycle source: {line}");
        for mac in ["!(", "![", "! {", "!{"] {
            assert!(!line.contains(mac), "a macro in lifecycle source: {line}");
        }
    }
}

#[test]
fn the_damage_hook_names_the_source() {
    use super::{Attack, HurtSource, Hurting, hurt_server_args, mob_source};
    use horizon_client::health::NO_ATTACK;
    use horizon_client::mobs::{Damage, DamageKind as K, Who};
    let source = |kind, attacker| {
        let s = mob_source(
            &Damage {
                kind,
                attacker,
                from: None,
                attacker_species: None,
                direct: false,
                direct_on_fire: false,
            },
            &Attack {
                attacker: 7,
                projectile: None,
                direct: None,
                player_uuid: None,
                held: Default::default(),
                ..Default::default()
            },
        );
        (s.damage_type, s.causing, s.direct)
    };
    let zombie = Some(Who::Mob(3));
    // A registered type of a datapack reaches the hook under its own id.
    let scorch = K::Named(horizon_client::mobs::NamedDamage::new("demo:scorch", 0));
    assert_eq!(source(scorch, None), ("demo:scorch", 0, 0));
    assert_eq!(source(scorch, zombie), ("demo:scorch", 3, 0));
    assert_eq!(source(K::MobAttack, zombie), ("minecraft:mob_attack", 3, 3));
    assert_eq!(source(K::Thorns, zombie), ("minecraft:thorns", 3, 3));
    assert_eq!(source(K::Arrow, zombie), ("minecraft:arrow", 3, 0));
    let during = |kind| {
        let s = mob_source(
            &Damage {
                kind,
                attacker: zombie,
                from: None,
                attacker_species: None,
                direct: false,
                direct_on_fire: false,
            },
            &Attack {
                attacker: 7,
                projectile: Some(912),
                direct: None,
                player_uuid: None,
                held: Default::default(),
                ..Default::default()
            },
        );
        (s.damage_type, s.direct)
    };
    // The impact's projectile is the direct entity only when the type names it.
    assert_eq!(during(K::Arrow), ("minecraft:arrow", 912));
    assert_eq!(during(K::WitherSkull), ("minecraft:wither_skull", 912));
    assert_eq!(during(K::IndirectMagic), ("minecraft:indirect_magic", 912));
    // magic() and a blast do not, even while that projectile's attack is in scope.
    assert_eq!(during(K::Magic), ("minecraft:magic", 0));
    assert_eq!(during(K::Explosion), ("minecraft:player_explosion", 0));
    let blast = source(K::Explosion, zombie);
    assert_eq!(blast, ("minecraft:player_explosion", 3, 0));
    // A player behind a mob's hit is the one whose attack the level lends; a fall has no
    // source.
    let hit = source(K::PlayerAttack, Some(Who::Player));
    assert_eq!(hit, ("minecraft:player_attack", 7, 7));
    assert_eq!(source(K::Fall, None), ("minecraft:fall", 0, 0));
    let arrow = HurtSource {
        damage_type: "minecraft:arrow",
        causing: 4,
        direct: 0,
        position: None,
    };
    let player = (2, "minecraft:player", arrow);
    assert_eq!(
        hurt_server_args(Hurting::Player(2, arrow), &NO_ATTACK),
        player
    );
    let dragon = (5, "minecraft:ender_dragon", arrow);
    assert_eq!(
        hurt_server_args(Hurting::Dragon(5, arrow), &NO_ATTACK),
        dragon
    );
    assert_eq!(
        hurt_server_args(Hurting::Entity(6, "minecraft:item", arrow), &NO_ATTACK),
        (6, "minecraft:item", arrow)
    );
}

/// A mod container opens a slot grid or a furnace's menu, by its slot
/// count; no menu with rules of its own (a brewing stand's, a crafter's).
#[test]
fn mod_menus_are_slot_grids_and_furnaces() {
    use super::mod_menu;
    assert_eq!(mod_menu("minecraft:hopper"), Some(("minecraft:hopper", 5)));
    assert_eq!(mod_menu("minecraft:generic_9x3").map(|m| m.1), Some(27));
    assert_eq!(mod_menu("minecraft:furnace").map(|m| m.1), Some(3));
    assert_eq!(mod_menu("minecraft:brewing_stand"), None);
    assert_eq!(mod_menu("hopper"), None);
}

/// The config folder is `config/` beside `options.txt`, made when
/// missing.
#[test]
fn config_dir_is_config_in_the_game_folder() {
    use super::config_dir;
    let root = std::env::temp_dir().join(format!("horizon-config-dir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    assert!(!root.join("config").exists());
    let dir = config_dir(&root).unwrap();
    assert_eq!(dir, root.join("config"));
    assert!(dir.is_dir());
    assert_eq!(config_dir(&root).unwrap(), dir);
    let _ = std::fs::remove_dir_all(&root);
}

/// Vanilla's F3 draws a column in each top corner (`extractLines`, left
/// and right aligned), and its charts along the bottom.
#[test]
fn the_debug_screen_takes_both_top_corners_and_its_charts_corners() {
    use super::{Corner, debug_takes};
    for corner in Corner::ALL {
        assert!(!debug_takes(corner, false, [true, true]), "{corner:?}");
    }
    assert!(debug_takes(Corner::TopLeft, true, [false, false]));
    assert!(debug_takes(Corner::TopRight, true, [false, false]));
    assert!(!debug_takes(Corner::BottomLeft, true, [false, false]));
    assert!(!debug_takes(Corner::BottomRight, true, [false, false]));
    assert!(debug_takes(Corner::BottomLeft, true, [true, false]));
    assert!(!debug_takes(Corner::BottomRight, true, [true, false]));
    assert!(debug_takes(Corner::BottomRight, true, [false, true]));
}

/// An image is taken whole, and only when it fits its slot.
#[test]
fn a_mod_image_is_taken_whole_and_only_when_it_fits() {
    use super::mod_image_fits;
    assert!(mod_image_fits(4, 2, 32, 1024, 1024));
    assert!(mod_image_fits(1024, 1024, 1024 * 1024 * 4, 1024, 1024));
    assert!(!mod_image_fits(0, 2, 0, 1024, 1024));
    assert!(!mod_image_fits(4, 2, 31, 1024, 1024));
    assert!(!mod_image_fits(4, 2, 33, 1024, 1024));
    assert!(!mod_image_fits(2048, 1, 2048 * 4, 1024, 1024));
}
