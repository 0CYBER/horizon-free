use super::*;

fn options() -> impl Iterator<Item = Opt> {
    let groups = pages().into_iter().flat_map(|page| page.groups);
    groups.flat_map(|(_, opts)| opts)
}

/// The mask drawn as rows of `#` and `.` over `-r..=r`.
fn picture(m: &Mask, r: i32) -> Vec<String> {
    (-r..=r)
        .map(|y| {
            (-r..=r)
                .map(|x| if m.get(x, y) { '#' } else { '.' })
                .collect()
        })
        .collect()
}

#[test]
fn the_default_crosshair_covers_vanillas_sprite() {
    // hud/crosshair.png: a 15x15 plus sign, one pixel wide, through the middle.
    let m = Crosshair::default().mask();
    for y in -7..=7 {
        for x in -7..=7 {
            assert_eq!(m.get(x, y), x == 0 || y == 0, "({x}, {y})");
        }
    }
    assert!(!m.get(8, 0) && !m.get(0, -8));
    assert_eq!(
        m.runs().count(),
        15,
        "one run per row: 14 single pixels and the bar"
    );
}

#[test]
fn gap_thickness_shape_and_dot_change_the_pixels() {
    let c = Crosshair {
        size: 2,
        gap: 1,
        ..Default::default()
    };
    assert_eq!(
        picture(&c.mask(), 3),
        [
            "...#...", "...#...", ".......", "##...##", ".......", "...#...", "...#...",
        ]
    );
    let dotted = Crosshair { dot: true, ..c };
    assert!(dotted.mask().get(0, 0));
    let t = Crosshair {
        shape: Shape::T,
        thickness: 3,
        size: 1,
        ..Default::default()
    };
    assert_eq!(
        picture(&t.mask(), 2),
        [".....", "#####", "#####", "#####", ".###."]
    );
    let x = Crosshair {
        shape: Shape::X,
        size: 2,
        ..Default::default()
    };
    assert_eq!(
        picture(&x.mask(), 2),
        ["#...#", ".#.#.", "..#..", ".#.#.", "#...#"]
    );
    let square = Crosshair {
        shape: Shape::Square,
        size: 2,
        ..Default::default()
    };
    assert_eq!(
        picture(&square.mask(), 2),
        ["#####", "#...#", "#...#", "#...#", "#####"]
    );
    let ring = Crosshair {
        shape: Shape::Circle,
        size: 3,
        ..Default::default()
    };
    let p = picture(&ring.mask(), 3);
    assert_eq!(p[3], "#.....#", "{p:?}");
    assert_eq!(p[0], "..###..", "{p:?}");
    assert!(!ring.mask().get(0, 0));
    let dot = Crosshair {
        shape: Shape::Dot,
        thickness: 2,
        ..Default::default()
    };
    assert_eq!(picture(&dot.mask(), 1), ["...", ".##", ".##"]);
}

#[test]
fn the_outline_rings_the_shape_without_covering_it() {
    let dot = Crosshair {
        shape: Shape::Dot,
        ..Default::default()
    };
    assert_eq!(
        picture(&dot.mask().rim(), 2),
        [".....", ".###.", ".#.#.", ".###.", "....."]
    );
    let mut cache = CrosshairCache::default();
    let (shape, rim) = cache.runs(&Crosshair {
        outline: true,
        ..Crosshair::default()
    });
    assert_eq!(shape.len(), 15);
    // Rows -8 and 8 (one run each), and the rows beside the bar: three runs each
    // (left of it, between, right of it) except where the arms meet it.
    assert!(rim.iter().all(|&(x0, _, x1)| x1 > x0));
    assert!(rim.iter().any(|&(_, y, _)| y == -8) && rim.iter().any(|&(_, y, _)| y == 8));
}

#[test]
fn options_round_trip_and_cycle_both_ways() {
    let d = Pvp::default();
    let mut text = String::new();
    d.serialize(&mut text);
    let mut back = Pvp::default();
    for line in text.lines() {
        let (k, v) = line.split_once(':').unwrap();
        assert!(back.parse_line(k, v), "{k}");
    }
    assert_eq!(back, d);
    let mut p = Pvp::default();
    for opt in options() {
        opt.cycle(&mut p, false);
    }
    assert!(p.crosshair.changed() && p.crosshair.outline && p.crosshair.dot);
    assert_eq!(p.crosshair.shape, Shape::T);
    assert_eq!(p.crosshair.size, 8);
    assert_eq!(p.crosshair.hover, Some(Colour::Inverted));
    // From vanilla's values, one click: the overlays' sizes wrap to their smallest.
    let t = p.tweaks;
    assert_eq!((t.fire_lower, t.shield_size, t.totem_size), (10, 50, 25));
    assert_eq!(t.glint, Some(Colour::White));
    assert!(t.clear_water && t.clear_lava && t.sneak_snap && t.legacy_crouch_pose);
    assert_eq!(
        (t.time, t.weather),
        (Some(ViewTime::Morning), Some(ViewWeather::Clear))
    );
    let c = p.chat;
    assert!(c.timestamps && c.compact && c.copy && c.search);
    let mut text = String::new();
    p.serialize(&mut text);
    let mut read = Pvp::default();
    text.lines().for_each(|l| {
        let (k, v) = l.split_once(':').unwrap();
        read.parse_line(k, v);
    });
    assert_eq!(read, p);
    // Down from the lowest wraps to the highest; bad values keep what was there.
    Opt::CrosshairThickness.cycle(&mut p, true);
    Opt::CrosshairThickness.cycle(&mut p, true);
    assert_eq!(p.crosshair.thickness, THICKNESSES.1);
    Opt::CrosshairHover.cycle(&mut p, true);
    assert_eq!(p.crosshair.hover, None);
    assert!(p.parse_line("crosshairSize", "99") && p.crosshair.size == SIZES.1);
    assert!(p.parse_line("crosshairColour", "plaid") && p.crosshair.colour == Colour::White);
    assert!(!p.parse_line("fullbright", "true"));
    assert!(p.parse_line("totemSize", "5") && p.tweaks.totem_size == TOTEM_SIZES.0);
}

#[test]
fn sneak_snap_cycles_both_ways_and_round_trips() {
    let mut p = Pvp::default();
    assert!(!p.tweaks.sneak_snap);
    Opt::SneakSnap.cycle(&mut p, false);
    assert!(p.tweaks.sneak_snap);
    assert_eq!(Opt::SneakSnap.switch(&p), Some(true));
    let mut text = String::new();
    p.serialize(&mut text);
    assert!(text.lines().any(|l| l == "sneakSnap:true"), "{text}");
    let mut read = Pvp::default();
    for line in text.lines() {
        let (k, v) = line.split_once(':').unwrap();
        assert!(read.parse_line(k, v), "{k}");
    }
    assert_eq!(read, p);
    Opt::SneakSnap.cycle(&mut read, true);
    assert!(!read.tweaks.sneak_snap);
}

#[test]
fn legacy_crouch_pose_cycles_both_ways_and_round_trips() {
    let mut p = Pvp::default();
    assert!(!p.tweaks.legacy_crouch_pose);
    Opt::LegacyCrouchPose.cycle(&mut p, false);
    assert!(p.tweaks.legacy_crouch_pose);
    assert_eq!(Opt::LegacyCrouchPose.switch(&p), Some(true));
    let mut text = String::new();
    p.serialize(&mut text);
    assert!(text.lines().any(|l| l == "legacyCrouchPose:true"), "{text}");
    let mut read = Pvp::default();
    for line in text.lines() {
        let (k, v) = line.split_once(':').unwrap();
        assert!(read.parse_line(k, v), "{k}");
    }
    assert_eq!(read, p);
    Opt::LegacyCrouchPose.cycle(&mut read, true);
    assert!(!read.tweaks.legacy_crouch_pose);
}

#[test]
fn the_pvp_preset_turns_its_options_on_and_keeps_their_settings() {
    use crate::mod_list::{Installed, NativePage};
    let mut s = crate::settings::Settings::default();
    s.extras.pvp.crosshair.colour = Colour::Green;
    s.extras.pvp.tweaks.fire_lower = 60;
    let installed = |id: &str| Installed {
        id: id.into(),
        title: id.into(),
        description: String::new(),
        problem: None,
        dev: false,
        native: Some(NativePage::default()),
    };
    s.mods.installed = vec![installed("fps_overlay"), installed("zoom")];
    s.mods.disabled.insert("fps_overlay".into());
    apply_preset(&mut s);
    let p = &s.extras.pvp;
    assert!(p.hud.armour && p.hud.effects);
    assert!(s.toggle_sprint && !s.toggle_crouch);
    // What the player had chosen stays: the crosshair's colour, a lower fire already set.
    assert_eq!(p.crosshair.colour, Colour::Green);
    assert_eq!(p.tweaks.fire_lower, 60);
    // The FPS counter the player had turned off is on; keystrokes isn't installed: nothing.
    assert!(!s.mods.disabled.contains("fps_overlay"));
    assert!(s.mods.enabled.contains("fps_overlay") && !s.mods.enabled.contains("keystrokes"));
    let mut fresh = crate::settings::Settings::default();
    apply_preset(&mut fresh);
    assert_eq!(fresh.extras.pvp.tweaks.fire_lower, PRESET_FIRE_LOWER);
}

#[test]
fn the_glint_colour_reaches_the_shaders_as_rgb_bytes() {
    let mut t = Tweaks::default();
    assert_eq!(t.glint_texel(), 0, "vanilla's glint");
    t.glint = Some(Colour::Red);
    // unpack4x8unorm reads the low byte first: r = 1, g = 0, b = 0, a = 1.
    assert_eq!(t.glint_texel().to_le_bytes(), [255, 0, 0, 255]);
}

#[test]
fn outline_and_hit_colours_default_to_vanillas() {
    // Turned on with their first settings, they give vanilla's colours: the outline's
    // 0x66000000 (LevelRenderer) and OverlayTexture's hurt texel 0xB2FF0000.
    let o = Outline::default();
    assert_eq!(o.colour.with_opacity(o.opacity), 0x6600_0000);
    assert_eq!(o.fill(), None);
    let [r, g, b, a] = crate::overlay::HURT_TEXEL;
    let hit = Hit {
        opacity: 31,
        ..Default::default()
    };
    let [hit_r, hit_g, hit_b, hit_a] = hit.texel().to_le_bytes();
    assert_eq!((hit_r, hit_g, hit_b), (r, g, b));
    assert!((1..=3).contains(&(a - hit_a)), "a percent over vanilla's");
    assert_eq!(
        (Outline::default().stroke(), Hit::default().texel()),
        (None, 0)
    );
    // Fully opaque cyan covers the entity entirely: none of its own colour stays.
    let cyan = Hit {
        colour: Colour::Cyan,
        opacity: 100,
    };
    assert_eq!(cyan.texel().to_le_bytes(), [0x40, 0xFF, 0xFF, 0]);
    let mut p = Pvp::default();
    Opt::OutlineFill.cycle(&mut p, false);
    assert_eq!(p.outline.fill(), Some(0x40FF_FFFF), "white at 25%");
    Opt::OutlineOpacity.cycle(&mut p, true);
    Opt::OutlineOpacity.cycle(&mut p, true);
    Opt::OutlineOpacity.cycle(&mut p, true);
    Opt::OutlineOpacity.cycle(&mut p, true);
    assert_eq!(p.outline.opacity, 100, "down from 10% wraps to 100%");
    Opt::OutlineColour.cycle(&mut p, true);
    assert_eq!(p.outline.colour, Colour::Magenta, "never Inverted");
    let mut text = String::new();
    p.serialize(&mut text);
    let mut read = Pvp::default();
    for line in text.lines() {
        let (k, v) = line.split_once(':').unwrap();
        assert!(read.parse_line(k, v), "{k}");
    }
    assert_eq!(read, p);
}

#[test]
fn every_option_and_value_has_its_english_text() {
    let en = crate::lang::Language::load(&[], "en_us");
    for opt in Opt::ALL {
        assert_eq!(en.get(opt.caption_key()), Some(opt.caption()), "{opt:?}");
        assert_eq!(
            en.get(opt.description_key()),
            Some(opt.description()),
            "{opt:?}"
        );
    }
    for page in pages() {
        for name in page.groups.iter().map(|g| g.0).chain([page.name]) {
            assert!(en.get(name).is_some(), "{name}");
        }
    }
    for c in Corner::ALL {
        let key = format!("horizon.pvp.corner.{}", c.name());
        assert_eq!(en.get(&key), Some(c.label()), "{key}");
    }
    let names = Colour::ALL.map(|c| (format!("horizon.pvp.colour.{}", c.name()), c.english()));
    let shapes = Shape::ALL.map(|c| (format!("horizon.pvp.shape.{}", c.name()), c.english()));
    let times = ViewTime::ALL.map(|c| (format!("horizon.pvp.time.{}", c.name()), c.english()));
    let weathers =
        ViewWeather::ALL.map(|c| (format!("horizon.pvp.weather.{}", c.name()), c.english()));
    assert_eq!(en.get("horizon.pvp.view.world"), Some("World's"));
    for (key, english) in names.iter().chain(&shapes).chain(&times).chain(&weathers) {
        assert_eq!(en.get(key), Some(*english), "{key}");
    }
}

/// Legacy leaves out what 1.9 added to a hit: its sounds only with the sounds option, the
/// sweep and hearts always; the indicator stays when kept. Modern changes nothing.
#[test]
fn combat_feel_reaches_the_look() {
    let mut pvp = Pvp::default();
    assert_eq!(pvp.look(), Look::default(), "vanilla's look");
    let strong = "minecraft:entity.player.attack.strong";
    pvp.combat.legacy = true;
    let look = pvp.look();
    assert!(look.legacy_pose && look.hide_attack_particles && look.hide_attack_indicator);
    assert!(!look.mutes_sound(strong), "only with the sounds option");
    pvp.combat.sounds = true;
    pvp.combat.indicator = true;
    let look = pvp.look();
    assert!(look.mutes_sound(strong) && !look.hide_attack_indicator);
}

#[test]
fn hitbox_options_start_as_vanillas_and_stay_within_its_width() {
    let mut pvp = Pvp::default();
    assert_eq!(pvp.look().hitboxes, Look::default().hitboxes);
    // No click and no line of the file goes over vanilla's 2.5 pixels, or under one.
    for _ in 0..12 {
        Opt::HitboxThickness.cycle(&mut pvp, true);
        assert!((1.0..=2.5).contains(&pvp.look().hitboxes.width));
    }
    assert!(pvp.parse_line("hitboxThickness", "200"));
    assert_eq!(pvp.look().hitboxes.width, 2.5);
    assert!(pvp.parse_line("hitboxThickness", "5"));
    assert!(pvp.parse_line("hitboxEyeLine", "false"));
    assert!(pvp.parse_line("hitboxLookLine", "false"));
    assert!(pvp.parse_line("hitboxColour", "cyan"));
    // The crosshair's blend is no colour for a line.
    assert!(pvp.parse_line("hitboxColour", "inverted"));
    let style = pvp.look().hitboxes;
    assert!(style.hide_eye_line && style.hide_look_line);
    assert_eq!((style.width, style.colour), (1.0, 0xFF40_FFFF));
}

#[test]
fn view_time_weather_and_sizes_reach_the_look() {
    let mut pvp = Pvp::default();
    pvp.tweaks.time = Some(ViewTime::Midnight);
    pvp.tweaks.weather = Some(ViewWeather::Thunder);
    pvp.tweaks.totem_size = 50;
    pvp.tweaks.fire_lower = 40;
    let look = pvp.look();
    assert_eq!(look.day_time(9 * 24000 + 5000), 9 * 24000 + 18000);
    assert_eq!(look.weather, Some((1.0, 1.0)));
    assert_eq!((look.totem_scale, look.fire_lower), (0.5, 0.4));
}

#[test]
fn shield_chat_fluids_and_frame_colours_reach_the_look() {
    let mut pvp = Pvp::default();
    pvp.tweaks.shield_size = 60;
    pvp.tweaks.clear_lava = true;
    pvp.tweaks.clear_water = true;
    pvp.tweaks.glint = Some(Colour::Red);
    pvp.chat.timestamps = true;
    pvp.chat.compact = true;
    pvp.chat.copy = true;
    pvp.chat.search = true;
    pvp.hud.effects = true;
    pvp.outline.thickness = 2;
    pvp.hit.colour = Colour::White;
    let look = pvp.look();
    assert_eq!(look.shield_size, 60);
    assert!(look.clear_lava && look.clear_water);
    assert_eq!(look.frame.glint.to_le_bytes(), [255, 0, 0, 255]);
    // What isn't changed stays vanilla's: black at 40%, and a hurt entity covered 30%.
    assert_eq!(look.frame.outline, Some((0x6600_0000, 2.0)));
    let [_, _, _, a] = crate::overlay::HURT_TEXEL;
    let white = u32::from_le_bytes([255, 255, 255, a]);
    assert_eq!(look.frame.hurt_texel, white);
    assert!(look.chat.timestamps && look.chat.compact && look.chat.copy && look.chat.search);
    assert!(look.hide_effect_icons);
}

/// A mixed colour is kept as `#rrggbb`; one the palette has keeps its name, so a settings file
/// reads the same in a version without the picker.
#[test]
fn mixed_colours_round_trip_and_bad_ones_change_nothing() {
    let mut p = Pvp::default();
    assert!(p.parse_line("hitboxColour", "#12aBef"));
    assert_eq!(p.hitboxes.colour, Colour::Rgb([0x12, 0xAB, 0xEF]));
    assert_eq!(p.look().hitboxes.colour, 0xFF12_ABEF);
    assert_eq!(p.hitboxes.colour.label(), "#12ABEF");
    let mut text = String::new();
    p.serialize(&mut text);
    assert!(text.lines().any(|l| l == "hitboxColour:#12abef"), "{text}");
    for bad in ["#12abe", "#12abeff", "#+2abef", "#12ab\u{e9}", "#"] {
        assert!(p.parse_line("hitboxColour", bad));
        assert_eq!(p.hitboxes.colour, Colour::Rgb([0x12, 0xAB, 0xEF]), "{bad}");
    }
    assert!(p.parse_line("hitboxColour", "#ff0000"));
    assert_eq!(p.hitboxes.colour, Colour::Red);
}

/// Older files have a switch for the crosshair, the outline and the hit colour. One that was off
/// keeps what was set under it from showing.
#[test]
fn a_switch_an_older_file_has_off_leaves_vanillas_look() {
    let read = |switch: bool| {
        crate::extras::Extras::parse(&format!(
            "crosshair:{switch}\ncrosshairShape:x\noutline:{switch}\noutlineFill:red\nhit:{switch}\nhitColour:blue\n"
        ))
        .pvp
    };
    assert_eq!(read(false), Pvp::default());
    let on = read(true);
    assert_eq!(on.crosshair.shape, Shape::X);
    assert_eq!(on.outline.fill, Some(Colour::Red));
    assert_eq!(on.hit.colour, Colour::Blue);
    // The last of a repeated switch counts.
    let repeated = |first: bool| {
        let last = !first;
        crate::extras::Extras::parse(&format!(
            "crosshair:{first}\ncrosshair:{last}\ncrosshairShape:x\n"
        ))
        .pvp
    };
    assert_eq!(repeated(false).crosshair.shape, Shape::X);
    assert_eq!(repeated(true), Pvp::default());
    // Spaces round a key don't matter, as for every other line.
    let spaced = crate::extras::Extras::parse(" crosshair : false\n crosshairShape : x\n");
    assert_eq!(spaced.pvp, Pvp::default());
}
