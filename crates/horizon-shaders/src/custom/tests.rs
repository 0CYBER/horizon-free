use super::*;
use crate::Macros;

fn custom(text: &str) -> Custom {
    Custom::parse(&Properties::parse(text, &Macros::standard()))
}

#[test]
fn one_trailing_terminator_preserves_variable_and_uniform_values() {
    for text in [
        "variable.float.base = 0.25;\nuniform.float.answer = base * 2;\n",
        "variable.float.base = 0.25;  \nuniform.float.answer = base * 2;  \n",
        "variable.float.base = 0.25\nuniform.float.answer = base * 2\n",
    ] {
        let mut parsed = custom(text);
        assert!(parsed.notes.is_empty(), "{:?}", parsed.notes);
        assert_eq!(parsed.eval(0.016, &|_| None), [Val::scalar(0.5)]);
        assert!(parsed.notes.is_empty(), "{:?}", parsed.notes);
    }
}

#[test]
fn terminator_does_not_allow_extra_statements_or_empty_expressions() {
    for expression in ["0.5; 0.1", "0.5;;", ";"] {
        let parsed = custom(&format!("uniform.float.answer = {expression}\n"));
        assert!(!parsed.notes.is_empty(), "{expression}");
        assert_eq!(parsed.uniforms().count(), 0);
    }
}

#[test]
fn expressions_follow_c_precedence_and_file_order() {
    let mut c = custom(
        "variable.float.a = 1 + 2 * 3 - 4 % 3\n\
             uniform.float.b = a / 2\n\
             uniform.bool.c = a > 5 && !(b < 1) || false\n\
             uniform.int.d = -7 / 2\n\
             uniform.vec3.e = vec3(a, cameraPosition.y, 2) * 2\n\
             uniform.float.f = if(a < 0, 1, a < 7, 2, 3) + clamp(fmod(-1, 4), 0, 2.5) + min(4, 2, 3)\n\
             uniform.float.g = gbufferModelView.0.1 + frac(sunAngle - 0.25) + pi * 0\n\
             uniform.float.h = unknownThing + in(biome, 3, BIOME_DESERT)\n\
             uniform.bool.i = biome == BIOME_PALE_GARDEN || biome == BIOME_OLD\n\
             uniform.int.j = CAT_OCEAN + PPT_RAIN\n",
    );
    c.set_biomes(&["minecraft:beach", "minecraft:desert"]);
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let names: Vec<_> = c.uniforms().map(|u| u.0).collect();
    assert_eq!(names, ["b", "c", "d", "e", "f", "g", "h", "i", "j"]);
    let builtin = |n: &str| match n {
        "cameraPosition" => Some(Val::vector(&[1.0, 64.0, 2.0])),
        "sunAngle" => Some(Val::scalar(0.125)),
        // Desert, as Iris numbers it.
        "biome" => Some(Val::scalar(5.0)),
        "gbufferModelView" => {
            let mut m = Val::scalar(0.0);
            m.v[1] = 9.0; // column 0, row 1
            m.n = 16;
            Some(m)
        }
        _ => None,
    };
    let v = c.eval(0.016, &builtin);
    let x: Vec<f64> = v.iter().map(|v| v.v[0]).collect();
    assert_eq!(
        x,
        [
            3.0,
            0.0,
            0.0,
            0.0,
            2.0 + 2.5 + 2.0,
            9.0 + 0.875,
            0.0,
            0.0,
            12.0
        ]
    );
    // Iris 1.11.7 doesn't take `false` (#9126), `int = -7 / 2` (`/` gives a float, #9126) or
    // `vec3 * 2` (a vector and a scalar, #9086).
    assert_eq!(&v[3].v[..3], &[0.0, 0.0, 0.0]);
    assert_eq!(
        c.notes,
        [
            "`c` reads 0: `false` is unknown to custom uniforms",
            "`d` reads 0: it gives a float where `int` is declared",
            "`e` reads 0: `*` joins a vec3 and an int",
            "`h` reads 0: `unknownThing` is unknown to custom uniforms",
            "`BIOME_PALE_GARDEN` names no biome; it reads -1",
            "`BIOME_OLD` names no biome; it reads -1"
        ]
    );
}

/// `bossBattle` is an `int` built-in (spec 5.2): a custom uniform reading it keeps its
/// value in `int` and `float`, instead of reading 0 as an unknown name.
#[test]
fn boss_battle_is_an_int_built_in_for_custom_uniforms() {
    let mut c = custom(
        "uniform.int.a = bossBattle\n\
             uniform.float.b = bossBattle + 0.5\n",
    );
    let v = c.eval(0.016, &|n| (n == "bossBattle").then(|| Val::scalar(3.0)));
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let x: Vec<f64> = v.iter().map(|v| v.v[0]).collect();
    assert_eq!(x, [3.0, 3.5]);
}

/// `lightningBoltPosition` is a `vec4` built-in (spec 5.2): a custom uniform reading the
/// whole vector or one component keeps its value, instead of reading 0 as an unknown name.
#[test]
fn lightning_bolt_position_is_a_vec4_built_in_for_custom_uniforms() {
    let mut c = custom(
        "uniform.vec4.p = lightningBoltPosition\n\
             uniform.float.w = lightningBoltPosition.w\n",
    );
    let v = c.eval(0.016, &|n| {
        (n == "lightningBoltPosition").then(|| Val::vector(&[10.0, -2.0, 30.0, 1.0]))
    });
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    assert_eq!(&v[0].v[..4], &[10.0, -2.0, 30.0, 1.0]);
    assert_eq!(v[1].v[0], 1.0);
}

/// Iris 1.11.7, read back with probe packs of our own in three scenes: with the lower bound
/// above the upper one, `clamp(5.0, 3.0, 1.0)`, `clamp(0.0, 3.0, 1.0)` and
/// `clamp(2.0, 3.0, 1.0)` read 3, and `clamp(vec2(5.0, 0.5), vec2(3.0, 0.0), vec2(1.0, 1.0))`
/// reads (3, 0.5).
#[test]
fn clamp_with_its_bounds_crossed_gives_the_lower_one() {
    let mut c = custom(
        "uniform.float.a = clamp(5.0, 3.0, 1.0)\n\
             uniform.float.b = clamp(0.0, 3.0, 1.0)\n\
             uniform.float.c = clamp(2.0, 3.0, 1.0)\n\
             uniform.float.d = clamp(2.0, 1.0, 3.0)\n\
             uniform.float.e = clamp(-2.0, 1.0, 3.0)\n\
             uniform.vec2.f = clamp(vec2(5.0, 0.5), vec2(3.0, 0.0), vec2(1.0, 1.0))\n",
    );
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let v = c.eval(0.016, &|_| None);
    let x: Vec<f64> = v[..5].iter().map(|v| v.v[0]).collect();
    assert_eq!(x, [3.0, 3.0, 3.0, 2.0, 1.0]);
    assert_eq!(&v[5].v[..2], &[3.0, 0.5]);
}

/// Iris 1.11.7, read back with probe packs of our own after 3 s to 30 s in a scene:
/// `smooth(1.0 / 0.0, 5, 5)` reads +inf, `smooth(-1.0 / 0.0, 5, 5)` -inf and
/// `smooth(0.0 / 0.0, 5, 5)` NaN.
#[test]
fn smooth_keeps_an_infinite_value() {
    let mut c = custom(
        "uniform.float.a = smooth(1.0 / 0.0, 5, 5)\n\
             uniform.float.b = smooth(-1.0 / 0.0, 5, 5)\n\
             uniform.float.c = smooth(0.0 / 0.0, 5, 5)\n",
    );
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    for _ in 0..100 {
        let v = c.eval(0.016, &|_| None);
        assert_eq!(v[0].v[0], f64::INFINITY);
        assert_eq!(v[1].v[0], f64::NEG_INFINITY);
        assert!(v[2].v[0].is_nan());
    }
}

#[test]
fn smooth_halves_the_distance_per_tenth_of_its_fade_time() {
    let mut c = custom("uniform.float.s = smooth(1, target, 20, 5)\n");
    let mut target = 0.0;
    let mut run = |t: f64, dt: f64| {
        target = t;
        c.eval(dt, &|n: &str| (n == "target").then(|| Val::scalar(target)))[0].v[0]
    };
    assert_eq!(run(0.0, 0.0), 0.0);
    assert!((run(1.0, 2.0) - 0.5).abs() < 1e-9, "rising: fadeIn");
    assert!((run(0.0, 0.5) - 0.25).abs() < 1e-9, "falling: fadeOut");
}

/// Iris 1.11.7 with a probe pack of our own, over the scene suite's weather: `weather rain`
/// (the rain level climbs 0.01 a tick, vanilla's `ServerLevel.advanceWeatherCycle`) and a
/// picture 9.1 s later, then `weather clear` and a picture 9.2 s after that, then one more
/// 4.3 s on. Read there: `smooth(rainStrength, 20, 20)` 0.871, 0.118, 0.027;
/// `smooth(rainStrength, 2, 10)` 1.0, 0.020, 0.0; `smooth(rainStrength, 5, 5)` 1.0, 0.0, 0.0.
#[test]
fn smooth_follows_the_rain_as_iris_does() {
    let mut c = custom(
        "uniform.float.a = smooth(rainStrength, 20, 20)\n\
             uniform.float.b = smooth(rainStrength, 2, 10)\n\
             uniform.float.c = smooth(rainStrength, 5, 5)\n",
    );
    let dt = 1.0 / 60.0;
    let (mut rain, mut read) = (0.0f64, Vec::new());
    for (seconds, target) in [(9.1, 1.0), (9.2, 0.0), (4.3, 0.0)] {
        for _ in 0..(seconds / dt) as usize {
            rain = if target > rain {
                (rain + dt / 5.0).min(1.0)
            } else {
                (rain - dt / 5.0).max(0.0)
            };
            let r = rain;
            read = c.eval(dt, &|n: &str| (n == "rainStrength").then(|| Val::scalar(r)));
        }
        let got: Vec<f64> = read.iter().map(|v| v.v[0]).collect();
        let iris = match target {
            1.0 => [0.871, 1.0, 1.0],
            _ if seconds > 9.0 => [0.118, 0.020, 0.0],
            _ => [0.027, 0.0, 0.0],
        };
        for (g, i) in got.iter().zip(iris) {
            assert!((g - i).abs() < 0.03, "{got:?} against Iris's {iris:?}");
        }
    }
}

/// Iris 1.11.7 with a probe pack of our own (#9371): a step in `worldTime / 24000` from 0.25
/// to 0.75, read 1.355 s later, and a square wave's fall read 0.575 s later. Read there:
/// fades 3, 10 and 30 give 0.7282, 0.5545 and 0.3844; the default fade 0.0186. Our probe's
/// values fit a half-life of 0.1 s × the fade for every input tried (a fit, not Iris's code).
#[test]
fn smooth_steps_as_iris_does_for_other_inputs_and_the_default_fade() {
    let mut c = custom(
        "uniform.float.a = smooth(worldTime / 24000.0, 3.0)\n\
             uniform.float.b = smooth(worldTime / 24000.0, 10.0)\n\
             uniform.float.c = smooth(worldTime / 24000.0, 30.0)\n\
             uniform.float.d = smooth(if(worldTime > 15000, 0.0, 1.0))\n",
    );
    let mut hold = |time: f64, seconds: f64| {
        let mut read = Vec::new();
        for _ in 0..(seconds * 120.0).round() as usize {
            read = c.eval(1.0 / 120.0, &|n: &str| {
                (n == "worldTime").then(|| Val::scalar(time))
            });
        }
        read.iter().map(|v| v.v[0]).collect::<Vec<f64>>()
    };
    hold(6000.0, 60.0);
    let got = hold(18000.0, 1.355);
    for (g, iris) in got.iter().zip([0.7282, 0.5545, 0.3844]) {
        assert!((g - iris).abs() < 0.01, "{got:?}: Iris read {iris}");
    }
    hold(6000.0, 60.0);
    let got = hold(18000.0, 0.575);
    assert!(
        (got[3] - 0.0186).abs() < 0.005,
        "default fade: {got:?}, Iris read 0.0186"
    );
}

/// Iris 1.11.7 with a probe pack of our own (#9371): our probe's Iris readings fit a `smooth`
/// inside an `if` branch keeping its value while the branch isn't taken (within 0.008;
/// updated every frame misses by up to 0.14). A fit, not Iris's code. The probe's
/// `if(fmod(frameTimeCounter, 4) < 2, smooth(sq, 10), 0.5)`, with `sq` a square wave of 16 s
/// (1 for 8 s, then 0), read in Iris at these points of the wave: 1.214 s 0.5962, 5.557 s
/// 0.9205, 12.254 s 0.1965, 13.264 s 0.1041, 13.963 s 0.0603. Updated every frame, the
/// smooth would read 0.571, 0.979, 0.052, 0.026 and 0.016 there.
#[test]
fn smooth_in_a_branch_not_taken_keeps_its_value() {
    let mut c = custom(
        "variable.float.sq = if(fmod(frameTimeCounter, 16.0) < 8.0, 1.0, 0.0)\n\
             uniform.float.br = if(fmod(frameTimeCounter, 4.0) < 2.0, smooth(sq, 10.0), 0.5)\n",
    );
    let dt = 1.0 / 120.0;
    let mut iris = vec![
        (1.214, 0.5962),
        (5.557, 0.9205),
        (12.254, 0.1965),
        (13.264, 0.1041),
        (13.963, 0.0603),
    ];
    for frame in 0..16 * 120 * 20 {
        let t = frame as f64 * dt;
        let got = c.eval(dt, &|n: &str| {
            (n == "frameTimeCounter").then(|| Val::scalar(t))
        })[0]
            .v[0];
        // The last of 20 periods: the wave has long forgotten where it started.
        let phase = t - 16.0 * 19.0;
        if let Some(i) = iris.iter().position(|p| (phase - p.0).abs() < dt / 2.0) {
            let (at, want) = iris.remove(i);
            assert!(
                (got - want).abs() < 0.02,
                "{got} at {at} s, Iris read {want}"
            );
        }
    }
    assert!(iris.is_empty(), "not reached: {iris:?}");
}

/// After a restart `smooth` starts from its next value, as on the first frame, instead of
/// fading from the old one (a 1000-second fade from a dry run's zero).
#[test]
fn smooth_starts_again_from_its_next_value_after_a_restart() {
    let mut c = custom("uniform.float.s = smooth(target, 1000, 1000)\n");
    let eval = |c: &mut Custom, t: f64| {
        c.eval(0.05, &|n: &str| (n == "target").then(|| Val::scalar(t)))[0].v[0]
    };
    assert_eq!(eval(&mut c, 0.0), 0.0);
    assert!(eval(&mut c, 0.6) < 0.01, "the fade holds the old value");
    c.restart_smoothing();
    assert_eq!(eval(&mut c, 0.6), 0.6);
}

/// Iris 1.11.7, with a probe pack of our own (`scenes.json`'s caves after loading at the
/// spawn): `smooth(cameraPosition.y + 200.0, 1000, 1000)` read 294.1, 291.1 and 288.1 in three
/// scenes after teleports to y -5.4, -5.4 and 23.6, still fading from the spawn's 300, and
/// `smooth(biome_category + 0.0, 1000, 1000)` read the biome's 10.0 in every scene. Horizon
/// started both again after each teleport, from the frames before the chunk was loaded:
/// 194.6 and 0.4 (the biome reads 0 there).
#[test]
fn smooth_starts_once_the_biome_is_known_and_keeps_going_through_teleports() {
    let mut c = custom(
        "uniform.float.cat = smooth(biome_category + 0.0, 1000, 1000)\n\
             uniform.float.y = smooth(cameraPosition.y + 200.0, 1000, 1000)\n",
    );
    let frame = |c: &mut Custom, known: bool, cat: f64, y: f64| {
        c.world_frame(known);
        let out = c.eval(0.05, &|n: &str| match n {
            "biome_category" => Some(Val::scalar(cat)),
            "cameraPosition" => Some(Val::vector(&[0.5, y, 0.5])),
            _ => None,
        });
        (out[0].v[0], out[1].v[0])
    };
    // Loading: the camera's chunk isn't there yet, so its biome reads 0.
    frame(&mut c, false, 0.0, 100.0);
    frame(&mut c, false, 0.0, 100.0);
    assert_eq!(frame(&mut c, true, 10.0, 100.0), (10.0, 300.0));
    // A teleport: a few frames before the chunk is there, then the scene.
    for _ in 0..3 {
        frame(&mut c, false, 0.0, -5.38);
    }
    let (cat, y) = (0..60).fold((0.0, 0.0), |_, _| frame(&mut c, true, 10.0, -5.38));
    assert!(cat > 9.9, "the biome's category from the start: {cat}");
    assert!(y > 290.0, "still fading from the spawn's 300: {y}");
    // Forgotten, as by a pack history reset: it starts again from the first known frame.
    c.forget_world();
    frame(&mut c, false, 0.0, 100.0);
    assert_eq!(frame(&mut c, true, 10.0, 100.0), (10.0, 300.0));
}

#[test]
fn a_restart_at_a_tick_evaluates_that_tick_the_same_again() {
    let mut c = custom("uniform.float.r = random()\nuniform.float.s = smooth(target, 1000)\n");
    let eval = |c: &mut Custom, tick: u64, t: f64| {
        c.restart_at(tick);
        c.eval(0.05, &|n: &str| (n == "target").then(|| Val::scalar(t)))
    };
    let first = eval(&mut c, 7, 0.0);
    let other = eval(&mut c, 8, 0.6);
    assert_eq!(eval(&mut c, 7, 0.0), first);
    assert_ne!(other[0], first[0], "another tick draws another random");
    assert_eq!(other[1].v[0], 0.6, "smooth starts at its target");
}

/// Iris 1.11.7, with a probe pack of our own: a first argument written as a number is the
/// call's id when more follow (`smooth(1, 5, f)` reads 5, `smooth(5, f)` reads f); any
/// other first argument is the value (`smooth(1.5 * 2, 6.5)` reads 3).
#[test]
fn smooth_reads_a_leading_number_as_its_id() {
    let mut c = custom(
        "uniform.float.a = smooth(1, 5, 0.0001)\n\
             uniform.float.b = smooth(5, 0.0001)\n\
             uniform.float.c = smooth(2.5, 6, 0.0001)\n\
             uniform.float.d = smooth((2), 6, 0.0001)\n\
             uniform.float.e = smooth(y, 5, 0.0001)\n\
             uniform.float.f = smooth(1.5 * 2, 6.5)\n\
             uniform.float.g = smooth(-3, 6, 0.0001)\n\
             uniform.float.h = smooth(7, y)\n\
             uniform.float.i = smooth(4)\n",
    );
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let v = c.eval(0.016, &|n: &str| (n == "y").then(|| Val::scalar(6.96)));
    let x: Vec<f64> = v.iter().map(|v| v.v[0]).collect();
    assert_eq!(x, [5.0, 0.0001, 6.0, 6.0, 6.96, 3.0, -3.0, 6.96, 4.0]);
}

/// Iris 1.11.7 drops a uniform whose `smooth` has four arguments and no number first, or
/// five: it reads 0 there, as a uniform Horizon leaves out does.
#[test]
fn smooth_calls_iris_does_not_resolve_are_left_out() {
    let c = custom(
        "uniform.float.a = smooth(y, 5, 0.0001, 0.0001)\n\
             uniform.float.b = smooth(3, 6.5, 0.0001, 0.0001, 9)\n\
             uniform.float.c = smooth(3, 6.5, 0.0001, 0.0001)\n",
    );
    assert_eq!(c.uniforms().map(|u| u.0).collect::<Vec<_>>(), ["c"]);
    assert_eq!(c.notes.len(), 2, "{:?}", c.notes);
}

#[test]
fn bad_expressions_are_reported() {
    let c = custom("uniform.float.a = (1 + \nuniform.mat4.m = 1\nuniform.float.ok = 2\n");
    assert_eq!(c.uniforms().count(), 1);
    assert_eq!(c.notes.len(), 2, "{:?}", c.notes);
}

/// Iris 1.11.7, with our probe pack of #8995: an expression naming something the custom
/// uniforms can't see reads 0 as a whole, even in an `if` branch not taken, and so does
/// anything using its uniform or variable.
#[test]
fn a_name_custom_uniforms_cannot_see_fails_the_whole_expression() {
    let mut c = custom(
        "variable.float.v0 = fogStart * 0.0 + 2.0\n\
             variable.float.v1 = 5.0\n\
             uniform.float.u0 = 2.0\n\
             uniform.float.u1 = dimension * 0.0 + 2.0\n\
             uniform.float.u2 = fogColor.r * 0.0 + 2.0\n\
             uniform.float.u3 = notAName * 0.0 + 2.0\n\
             uniform.float.u4 = if(1 > 0, 2.0, fogStart)\n\
             uniform.float.u5 = u0 + 1.0\n\
             uniform.float.u6 = u2 + 1.0\n\
             uniform.float.u7 = v0 + 1.0\n\
             uniform.float.u8 = v1 + 1.0\n\
             uniform.float.u9 = frameTime * 0.0 + 2.0\n\
             uniform.vec3.w = vec3(skyColor.r, entityColor.a, blockEntityId) * 0.0 + 2.0\n\
             uniform.float.r = currentRenderedItemId * 0.0 + lightningBoltPosition.x + 2.0\n",
    );
    // The game gives every name here but `notAName` and `currentRenderedItemId`, as
    // Horizon's frame uniforms do (`lightningBoltPosition` included, a vec4 of zeros here).
    let builtin = |n: &str| match n {
        "notAName" | "currentRenderedItemId" => None,
        "fogColor" | "skyColor" => Some(Val::vector(&[0.5, 0.6, 0.7])),
        "entityColor" | "lightningBoltPosition" => Some(Val::vector(&[0.0; 4])),
        _ => Some(Val::scalar(1.0)),
    };
    let x: Vec<f64> = c.eval(0.016, &builtin).iter().map(|v| v.v[0]).collect();
    // `w` reads 0 as well: `vec3 * 0.0` joins a vector and a scalar (#9086).
    assert_eq!(
        x,
        [2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 6.0, 2.0, 0.0, 2.0]
    );
    assert_eq!(c.notes.len(), 9, "{:?}", c.notes);
    // The same on later frames, with no new notes.
    let again: Vec<f64> = c.eval(0.016, &builtin).iter().map(|v| v.v[0]).collect();
    assert_eq!(again, x);
    assert_eq!(c.notes.len(), 9, "{:?}", c.notes);
}

/// Iris 1.11.7, with our probe packs of #9086 (`final` drew each uniform, a vector's `.y`):
/// an expression without its declared shape, or joining a vector and a scalar, reads 0, and
/// so does a uniform using such a variable. Each row: the probe's line, then what Iris read
/// (`k5` reads our `skyColor.y` here; Iris read its own sky, 0.64). A variable isn't drawn:
/// its number follows Iris's warnings (`vbad` failed) and the uniforms reading it.
#[test]
fn an_expression_without_its_declared_shape_reads_zero() {
    const ROWS: &str = "\
            uniform.float.k0 = 2.0 | 2
            uniform.float.k1 = skyColor * 0.0 + 2.0 | 0
            uniform.vec3.k2 = skyColor * 0.0 + 2.0 | 0
            uniform.float.k3 = skyColor.y * 0.0 + 2.0 | 2
            uniform.vec3.k4 = vec3(skyColor.x * 0.0 + 2.0, skyColor.y * 0.0 + 2.0, skyColor.z * 0.0 + 2.0) | 2
            uniform.vec3.k5 = skyColor | 0.5
            uniform.float.k6 = skyColor | 0
            uniform.vec3.k7 = vec3(2.0, 2.0, 2.0) * 1.0 | 0
            uniform.vec3.k8 = vec3(2.0, 2.0, 2.0) + 0.0 | 0
            uniform.vec3.k9 = skyColor * vec3(0.0, 0.0, 0.0) + vec3(2.0, 2.0, 2.0) | 2
            uniform.float.k10 = vec3(2.0, 2.0, 2.0) | 0
            uniform.vec2.k11 = vec3(2.0, 2.0, 2.0) | 0
            uniform.vec3.w0 = 2.0 * vec3(1.0, 1.0, 1.0) | 0
            uniform.vec3.w1 = vec3(4.0, 4.0, 4.0) / 2.0 | 0
            uniform.vec3.w19 = vec3(2.0, 2.0, 2.0) % 3.0 | 0
            uniform.vec3.w2 = -vec3(-2.0, -2.0, -2.0) | 2
            uniform.vec3.z11 = vec3(4.0, 4.0, 4.0) / vec3(2.0, 2.0, 2.0) | 2
            uniform.vec3.x0 = vec3(2.0, 2.0, 2.0) + vec2(0.0, 0.0) | 0
            uniform.vec3.x17 = -skyColor + skyColor + vec3(2.0, 2.0, 2.0) | 2
            uniform.bool.z0 = !vec3(0.0, 0.0, 0.0) | 0
            uniform.bool.z2 = vec3(1.0, 1.0, 1.0) < vec3(2.0, 2.0, 2.0) | 0
            uniform.vec3.w5 = 2.0 | 0
            uniform.vec3.w6 = vec3(2.0) | 0
            uniform.vec3.z10 = vec3(2.0, 2.0) | 0
            uniform.vec3.w7 = vec3(vec2(2.0, 2.0), 2.0) | 0
            uniform.vec3.x6 = vec3(vec3(2.0, 2.0, 2.0)) | 0
            uniform.vec2.x8 = vec2(frameCounter * 0 + 2, 2) | 2
            uniform.vec4.w4 = vec4(2.0, 2.0, 2.0, 2.0) | 2
            uniform.vec3.w11 = abs(vec3(-2.0, -2.0, -2.0)) | 2
            uniform.vec2.z5 = floor(vec3(2.5, 2.5, 2.5)) | 0
            uniform.float.z6 = abs(skyColor) | 0
            uniform.vec3.w10 = max(vec3(2.0, 2.0, 2.0), vec3(0.0, 0.0, 0.0)) | 2
            uniform.vec3.w9 = max(vec3(2.0, 2.0, 2.0), 0.0) | 0
            uniform.vec3.x12 = min(vec3(2.0, 2.0, 2.0), vec3(3.0, 3.0, 3.0), vec3(4.0, 4.0, 4.0)) | 0
            uniform.vec3.y3 = clamp(vec3(2.0, 2.0, 2.0), vec3(0.0, 0.0, 0.0), vec3(3.0, 3.0, 3.0)) | 2
            uniform.vec3.w12 = clamp(vec3(2.0, 2.0, 2.0), 0.0, 3.0) | 0
            uniform.vec3.y9 = sqrt(vec3(4.0, 4.0, 4.0)) | 0
            uniform.vec3.x3 = pow(vec3(2.0, 2.0, 2.0), 1.0) | 0
            uniform.vec3.x11 = smooth(vec3(2.0, 2.0, 2.0), 0.0001, 0.0001) | 0
            uniform.vec3.w8 = if(1.0 > 0.0, vec3(2.0, 2.0, 2.0), vec3(0.0, 0.0, 0.0)) | 2
            uniform.vec3.x19 = if(1.0 > 0.0, vec3(2.0, 2.0, 2.0), 0.0) | 0
            uniform.float.x9 = if(vec3(1.0, 1.0, 1.0), 2.0, 0.0) | 0
            uniform.vec3.z12 = if(1.0 < 0.0, vec3(0.0, 0.0, 0.0), 1.0 > 0.0, vec3(2.0, 2.0, 2.0), vec3(0.0, 0.0, 0.0)) | 0
            uniform.vec3.z9 = ifb(1.0 > 0.0, vec3(2.0, 2.0, 2.0), vec3(0.0, 0.0, 0.0)) | 0
            uniform.float.x15 = gbufferModelView * 0.0 + 2.0 | 0
            uniform.float.x16 = gbufferModelView.0.0 * 0.0 + 2.0 | 2
            variable.vec3.vbad = vec3(2.0, 2.0, 2.0) * 1.0 | 0
            uniform.float.w13 = vbad.y | 0
            variable.vec3.vgood = vec3(2.0, 2.0, 2.0) | 2
            uniform.float.w14 = vgood.y | 2
            uniform.vec3.w16 = vgood * vgood * vec3(0.5, 0.5, 0.5) | 2";
    let rows: Vec<(&str, f64)> = (ROWS.lines())
        .map(|l| l.trim().split_once(" | ").unwrap())
        .map(|(line, x)| (line, x.parse().unwrap()))
        .collect();
    let mut c = custom(
        &rows
            .iter()
            .map(|r| format!("{}\n", r.0))
            .collect::<String>(),
    );
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let builtin = |n: &str| match n {
        "skyColor" => Some(Val::vector(&[0.25, 0.5, 0.75])),
        "gbufferModelView" => Some(Val::vector(&[0.0; 16])),
        "frameCounter" => Some(Val::scalar(7.0)),
        _ => None,
    };
    let got = c.eval(0.016, &builtin);
    let uniforms = rows.iter().filter(|r| r.0.starts_with("uniform."));
    assert_eq!(got.len(), uniforms.clone().count());
    for (v, (line, x)) in got.iter().zip(uniforms) {
        // A vector shows its `.y`, as the probe drew it; one reading 0 is 0 throughout.
        let shown = v.v[usize::from(v.n > 1)];
        assert!((shown - x).abs() < 1e-9, "{line}: {shown}, Iris {x}");
        assert!(*x != 0.0 || v.v[..v.n].iter().all(|&c| c == 0.0), "{line}");
    }
    let zeros = rows.iter().filter(|r| r.1 == 0.0).count();
    assert_eq!(c.notes.len(), zeros, "{:?}", c.notes);
}

/// Iris 1.11.7, with our probe packs of #9126 (`final` drew each uniform, a vector's `.y`):
/// an expression whose type isn't the declared one (an `int` given a float, a `float` given a
/// bool...), or that names `true`, `false` or a function Iris doesn't have, reads 0. Each row:
/// the probe's line, what Iris read (`-` where it depends on the world: the built-ins), and
/// `w` where Iris warned `Failed to resolve uniform`. Values are read from stripes, to 0.02.
#[test]
fn an_expression_without_its_declared_scalar_type_reads_zero() {
    const ROWS: &str = "\
            uniform.int.s0 = 2 | 2
            uniform.int.s1 = 2.0 | 0 | w
            uniform.float.s2 = 2 | 2
            uniform.int.s3 = 7 / 2 | 0 | w
            uniform.bool.s4 = 1 > 0 | 1
            uniform.float.s5 = 1 > 0 | 0 | w
            uniform.int.s6 = 1 > 0 | 0 | w
            uniform.bool.s7 = 2.0 | 0 | w
            uniform.float.s10 = frameCounter * 0 + 2 | 2
            uniform.int.t2 = 2 * 1.0 | 0 | w
            uniform.float.t4 = 7 / 2 | 3.5
            uniform.bool.t6 = 1 | 0 | w
            uniform.bool.t7 = true | 0 | w
            uniform.int.t8 = true | 0 | w
            uniform.float.t9 = true | 0 | w
            uniform.bool.t12 = !1 | 0 | w
            uniform.int.t17 = if(1 > 0, 2, 0) | 2
            uniform.int.t18 = round(2.4) | 0 | w
            uniform.bool.t21 = between(2.0, 1.0, 3.0) | 1
            uniform.float.t22 = between(2.0, 1.0, 3.0) | 0 | w
            uniform.int.t25 = max(2, 1.0) | 0 | w
            uniform.float.t26 = if(1 > 0, 2, 0) | 2
            uniform.float.q0 = if(1 < 0, 1.0, 1 > 0, 2.0, 0.0) | 2
            uniform.int.q1 = if(1 < 0, 1, 1 > 0, 2, 0) | 2
            uniform.float.q2 = randomInt(2.0, 2.0) | 0 | w
            uniform.bool.q4 = 1 > 0 || 1 | 0 | w
            uniform.bool.q11 = in(2.0, 1, 2) | 1
            uniform.vec2.v0 = eyeBrightness + vec2(0.0, 0.0) | 0 | w
            uniform.vec2.v1 = vec2(0.0, 0.0) + eyeBrightness | 0 | w
            uniform.vec2.v4 = eyeBrightness - eyeBrightness + vec2(2.0, 2.0) | 0 | w
            uniform.float.v5 = eyeBrightness.y / 100 | 2.4
            uniform.vec2.v6 = max(eyeBrightness, vec2(0.0, 0.0)) | 0 | w
            uniform.vec2.v7 = if(1 > 0, eyeBrightness, vec2(0.0, 0.0)) | 0 | w
            uniform.bool.v8 = (1 > 0) == 1 | 0 | w
            uniform.bool.v9 = 1 > (1 > 0) | 0 | w
            uniform.vec2.v14 = abs(eyeBrightness) | 0 | w
            uniform.int.v19 = fmod(5.0, 3) | 0 | w
            uniform.int.v20 = edge(1.5, 2.5) | 0 | w
            uniform.int.v21 = randomInt(2.0, 3.0) | 0 | w
            uniform.float.v25 = sin(1 > 0) | 0 | w
            uniform.float.v26 = between(1 > 0, 0, 2) * 0 + 2 | 0 | w
            uniform.int.o0 = (1 > 0) + 1 | 0 | w
            uniform.bool.o1 = (1 > 0) && 1 | 0 | w
            uniform.int.o5 = -(1 > 0) | 0 | w
            uniform.int.o6 = 5 % 3.0 | 0 | w
            uniform.int.o8 = if(1, 2, 0) | 0 | w
            uniform.float.o9 = if(1.0, 2.0, 0.0) | 0 | w
            uniform.int.o10 = if(1 > 0, 2, 1.0) | 0 | w
            uniform.float.o11 = if(1 > 0, 2, 1.0) | 2
            uniform.int.o14 = smooth(2, 0.0001) | 0 | w
            uniform.int.o16 = false | 0 | w
            uniform.bool.o17 = false | 0 | w
            uniform.vec2.o19 = eyeBrightness | 0 | w
            uniform.vec3.o20 = cameraPositionInt | 0 | w
            uniform.vec2.o21 = vec2(eyeBrightness.x, 2) | 2
            uniform.vec3.o22 = vec3(1 > 0, 2, 2) | 0 | w
            uniform.float.o24 = sin(0) + 2 | 2
            uniform.int.o25 = abs(-2.0) | 0 | w
            uniform.int.o27 = clamp(2, 0, 3.0) | 0 | w
            uniform.int.o30 = 2 + 0 * frameTimeCounter | 0 | w
            uniform.int.f0i = sin(1.5707963) | 0 | w
            uniform.int.f8i = torad(114.59156) | 0 | w
            uniform.float.f8f = torad(114.59156) | 2
            uniform.int.f16i = floor(2.5) | 2
            uniform.int.f17i = ceil(1.5) | 2
            uniform.int.f29i = pow(2, 1) | 0 | w
            uniform.int.f30i = fmod(5, 3) | 2
            uniform.int.f31i = lerp(0.5, 0, 4) | 0 | w
            uniform.float.f31f = lerp(0.5, 0, 4) | 0 | w
            uniform.int.f32i = mix(0, 4, 0.5) | 0 | w
            uniform.int.f33i = edge(1, 2) | 1
            uniform.bool.g0b = ifb(1 > 0, 1 > 0, 2 > 3) | 0 | w
            uniform.bool.g1b = ifb(1 > 0, 2, 3) | 0 | w
            uniform.bool.g2b = edge(1, 2) | 0 | w
            uniform.bool.g3b = between(2, 1, 3) | 1
            uniform.int.p0i = pi | 0 | w
            uniform.float.p0f = pi | 3.14
            uniform.bool.p0b = pi | 0 | w
            uniform.bool.p1b = BIOME_PLAINS | 0 | w
            uniform.int.p4i = notAFunction(2.0) | 0 | w
            uniform.int.b0i = frameCounter | -
            uniform.bool.b0b = frameCounter | 0 | w
            uniform.int.b4i = hideGUI | 0 | w
            uniform.bool.b4b = hideGUI | -
            uniform.int.b7i = frameTimeCounter | 0 | w
            uniform.bool.b7b = frameTimeCounter | 0 | w
            uniform.int.b19i = eyeBrightness.x | -
            uniform.bool.b19b = eyeBrightness.x | 0 | w
            uniform.int.b3_22i = centerDepthSmooth | 0 | w
            uniform.float.b3_22f = centerDepthSmooth | 0 | w
            uniform.bool.b3_22b = centerDepthSmooth | 0 | w
            uniform.int.b3_31i = currentRenderedItemId | -
            uniform.bool.b3_31b = currentRenderedItemId | 0 | w
            uniform.bool.b3_33b = worldTime | 0 | w";
    let rows: Vec<(&str, Option<f64>, bool)> = (ROWS.lines())
        .map(|l| {
            let mut p = l.trim().split(" | ");
            let line = p.next().unwrap();
            let x = p.next().unwrap().parse().ok();
            (line, x, p.next() == Some("w"))
        })
        .collect();
    let mut c = custom(
        &rows
            .iter()
            .map(|r| format!("{}\n", r.0))
            .collect::<String>(),
    );
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let builtin = |n: &str| match n {
        "frameCounter" | "worldTime" | "frameTimeCounter" => Some(Val::scalar(2.0)),
        "hideGUI" => Some(Val::scalar(1.0)),
        "sunAngle" => Some(Val::scalar(0.25)),
        "centerDepthSmooth" => Some(Val::scalar(0.5)),
        "eyeBrightness" => Some(Val::vector(&[0.0, 240.0])),
        "cameraPositionInt" => Some(Val::vector(&[1.0, 2.0, 3.0])),
        "cameraPosition" => Some(Val::vector(&[1.0, 64.0, 2.0])),
        _ => None,
    };
    let got = c.eval(0.016, &builtin);
    assert_eq!(got.len(), rows.len());
    for (v, (line, x, _)) in got.iter().zip(&rows) {
        let shown = v.v[usize::from(v.n > 1)];
        if let Some(x) = x {
            assert!((shown - x).abs() <= 0.02, "{line}: {shown}, Iris {x}");
        }
    }
    // Exactly the uniforms Iris warned about read 0, each with a note.
    let warned: Vec<&str> = (rows.iter().filter(|r| r.2))
        .map(|r| r.0.split(" = ").next().unwrap().rsplit('.').next().unwrap())
        .collect();
    let noted: Vec<&str> = (c.notes.iter())
        .filter(|n| n.contains("` reads 0: "))
        .map(|n| n[1..].split('`').next().unwrap())
        .collect();
    assert_eq!(noted, warned);
}

#[test]
fn deeply_nested_expressions_are_notes_not_a_stack_overflow() {
    let open = "(".repeat(100_000);
    for body in [
        format!("{open}1"),
        format!("{}1", "-".repeat(100_000)),
        format!("{}1", "!".repeat(100_000)),
        format!("{}1", "f(".repeat(100_000)),
    ] {
        let c = custom(&format!("uniform.float.x = {body}\n"));
        assert_eq!(c.notes.len(), 1, "{}", &body[..8]);
        assert!(c.uniforms().next().is_none());
    }
}

#[test]
fn a_long_chain_is_a_note_and_one_within_the_limit_evaluates_on_a_small_stack() {
    let chain = |terms: usize| vec!["1"; terms].join("+");
    let c = custom(&format!("uniform.float.x = {}\n", chain(100_000)));
    assert_eq!(c.notes.len(), 1);
    // The longest chain the limit allows must not overflow a 4 MiB stack, debug frames included.
    let value = std::thread::Builder::new()
        .stack_size(1 << 22)
        .spawn(move || {
            let mut c = custom(&format!("uniform.float.x = {}\n", chain(255)));
            assert!(c.notes.is_empty(), "{:?}", c.notes);
            let v = c.eval(0.0, &|_| None)[0].x();
            drop(c);
            v
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(value, 255.0);
}

#[test]
fn nesting_within_the_limit_still_parses() {
    let c = custom(&format!(
        "uniform.float.x = {}1{}\n",
        "(".repeat(30),
        ")".repeat(30)
    ));
    assert!(c.notes.is_empty(), "{:?}", c.notes);
}
