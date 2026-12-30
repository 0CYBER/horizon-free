/// `shadowProjection` and its inverse to the last bit, as a probe pack of ours read them
/// back in Iris 1.11.7, for `shadowDistance`, `shadowNearPlane` and `shadowFarPlane` (none
/// meaning the pack doesn't set it): a plane the pack sets is taken as it is, with no
/// 100-block offset; one it doesn't set is -100.05 (near) or 156 (far).
#[test]
fn the_shadow_projection_is_iris_s_for_the_pack_s_planes() {
    let hud = HudBatch::scratch([1280, 720]);
    let f = frame(&hud);
    let (o, z, one) = (0, 0x80000000, 0x3f800000);
    type Case = (f32, Option<f32>, Option<f32>, [u32; 4], [u32; 4]);
    // (distance, near, far, [side, m22, m32, -], [inverse side, m22, m32, -])
    let cases: [Case; 5] = [
        (
            100.0,
            None,
            None,
            [0x3c23d70a, 0xbbfff335, 0xbe5fc198, 0],
            [0x42c80001, 0xc3000666, 0xc1dfccc8, 0],
        ),
        (
            100.0,
            Some(0.5),
            Some(128.0),
            [0x3c23d70a, 0xbc808081, 0xbf810101, 0],
            [0x42c80000, 0xc27f0000, 0xc2808000, 0],
        ),
        (
            100.0,
            None,
            Some(128.0),
            [0x3c23d70a, 0xbc0fb013, 0xbdfb0128, 0],
            [0x42c80000, 0xc2e40ccc, 0xc15f9994, 0],
        ),
        (
            100.0,
            Some(0.05),
            None,
            [0x3c23d70a, 0xbc521e5f, 0xbf801503, 0],
            [0x42c80000, 0xc29bf333, 0xc29c0ccd, 0],
        ),
        (
            127.3,
            Some(1.7),
            Some(333.3),
            [0x3c00b42f, 0xbbc5a2bf, 0xbf814ffb, 0],
            [0x42fe9999, 0xc325cccc, 0xc3277fff, 0],
        ),
    ];
    for (distance, near, far, [side, m22, m32, _], [i_side, i22, i32, _]) in cases {
        let mut u = FrameUniforms {
            shadow: Shadow {
                distance,
                near,
                far,
                ..Shadow::default()
            },
            ..FrameUniforms::default()
        };
        u.update(&f, &PackInputs::default(), [1280, 720]);
        assert_eq!(
            bits(&u, "shadowProjection"),
            [side, o, o, o, o, side, o, o, o, o, m22, o, o, o, m32, one],
            "{near:?} {far:?}"
        );
        assert_eq!(
            bits(&u, "shadowProjectionInverse"),
            [
                i_side, z, z, o, z, i_side, z, o, z, z, i22, o, z, z, i32, one
            ],
            "{near:?} {far:?}"
        );
    }
}

/// Iris 1.11.7's camera and shadow matrices to the last bit, read back from its uniforms by
/// a probe pack of ours: on a texel boundary of the shadow map the last bit decides which
/// texel a fragment reads (#8464). Noon at 6000 ticks, looking west (yaw 90) with vanilla's
/// flying field of view (76.99999°) at 1280×720, the camera at (13.5, 69.62, -13.5).
#[test]
fn the_matrices_are_iris_to_the_last_bit() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut f = frame(&hud);
    f.camera = DVec3::new(13.5, 68.0 + f64::from(1.62f32), -13.5);
    f.yaw = 90.0;
    f.pitch = 0.0;
    f.fov_degrees = f32::from_bits(0x4299ffff);
    f.depth_far = 1024.0;
    f.sky.sun_angle = 0.0;
    f.sky.moon_angle = 180.0;
    let mut u = FrameUniforms::default();
    u.update(&f, &PackInputs::default(), [1280, 720]);
    let (o, one, minus) = (0, 0x3f800000, 0xbf800000);
    let (z, almost) = (0x80000000, 0x3f7fffff);
    assert_eq!(
        bits(&u, "gbufferModelView"),
        [
            o, o, almost, o, o, almost, o, o, 0xbf7fffff, o, o, o, o, o, o, one
        ]
    );
    assert_eq!(
        bits(&u, "gbufferModelViewInverse"),
        [
            o, o, 0xbf7fffff, o, o, almost, o, o, almost, o, o, o, z, z, z, one
        ]
    );
    assert_eq!(
        bits(&u, "gbufferProjection"),
        [
            0x3f350867, o, o, o, o, 0x3fa0eb07, o, o, o, o, 0xbf800333, minus, o, o, 0xbdcccf5c, o
        ]
    );
    assert_eq!(
        bits(&u, "gbufferProjectionInverse"),
        [
            0x3fb5017f, z, z, z, z, 0x3f4ba1af, o, z, z, z, z, 0xc11ffe00, z, z, minus, 0x41200200
        ]
    );
    // The origin's height is the camera's as a float, 69.620003, in steps of 2.
    assert_eq!(
        bits(&u, "shadowModelView"),
        [
            one, o, o, o, o, o, one, o, o, minus, z, o, 0x3f000000, 0x40200000, 0x3f1eb880, one
        ]
    );
    assert_eq!(
        bits(&u, "shadowModelViewInverse"),
        [
            one, o, o, o, o, o, minus, o, o, one, z, o, 0xbf000000, 0xbf1eb880, 0x40200000, one
        ]
    );
    assert_eq!(float(&u, "sunAngle")[0].to_bits(), 0x3e800000);

    // 9000 ticks (the sun 34.598564° past noon), yaw 200, pitch -30.
    f.yaw = 200.0;
    f.pitch = -30.0;
    f.sky.sun_angle = f32::from_bits(0x420a64ee);
    f.sky.moon_angle = f.sky.sun_angle + 180.0;
    u.update(&f, &PackInputs::default(), [1280, 720]);
    assert_eq!(
        bits(&u, "gbufferModelView"),
        [
            0x3f708fb1, 0xbe2f1d41, 0xbe97a745, o, o, 0x3f5db3d6, 0xbefffffe, o, 0x3eaf1d41,
            0x3ef08fb0, 0x3f50550b, o, o, o, o, one
        ]
    );
    assert_eq!(
        bits(&u, "shadowModelView"),
        [
            0x3f52b9ff, o, 0xbf115cdb, o, 0x3f115cdb, o, 0x3f52b9ff, o, o, minus, z, o, 0x3f437d12,
            0x40200000, 0x3e67e0f2, one
        ]
    );
    assert_eq!(float(&u, "sunAngle")[0].to_bits(), 0x3eb134f4);
}

/// `sunPosition`, `moonPosition`, `upPosition` and `shadowLightPosition` to the last bit, as
/// a probe pack of ours read them back in Iris 1.11.7: noon looking west, just after sunset
/// looking south (where Iris's sun is exactly 0 in z), and with `sunPathRotation = 30` at
/// 1000 ticks, at 13000 looking down 45° and at 12786 with yaw 200, pitch -30. The sky
/// angles are vanilla's timeline at those ticks.
#[test]
fn the_sun_moon_and_up_are_iris_s_to_the_last_bit() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut f = frame(&hud);
    let o = 0;
    type Case = (f32, f32, f32, u32, u32, [[u32; 3]; 3], bool);
    let cases: [Case; 5] = [
        (
            0.0,
            90.0,
            0.0,
            0,
            0x43340000,
            [[o, 0x42c7fffe, o], [o, 0xc2c7fffe, o], [o, 0x42c7fffe, o]],
            true,
        ),
        (
            0.0,
            0.0,
            0.0,
            0x42b420b1,
            0x4387082c,
            [
                [0x42c7fff7, 0xbde43dae, o],
                [0xc2c7fff7, 0x3de4376e, o],
                [o, 0x42c7ffff, o],
            ],
            false,
        ),
        (
            30.0,
            90.0,
            0.0,
            0x4394c5da,
            0x43eec5da,
            [
                [0x41b8fb81, 0x42203312, 0x42b15411],
                [0xc1b8fb8c, 0xc220331b, 0xc2b1540f],
                [o, 0x42c7fffe, o],
            ],
            true,
        ),
        (
            30.0,
            0.0,
            45.0,
            0x42bb0aec,
            0x4388c2bb,
            [
                [0x42c79f54, 0xbfcb7a52, 0xc0bdd8f1],
                [0xc2c79f54, 0x3fcb7a25, 0x40bdd8c7],
                [o, 0x428d6bdc, 0x428d6bde],
            ],
            false,
        ),
        (
            30.0,
            200.0,
            -30.0,
            0x42b420b1,
            0x4387082c,
            [
                [0xc2bbe678, 0x41885944, 0x41edb502],
                [0x42bbe677, 0xc1885947, 0xc1edb4fc],
                [o, 0x42ad347e, 0xc247fffe],
            ],
            false,
        ),
    ];
    for (tilt, yaw, pitch, sun, moon, [sun_at, moon_at, up], day) in cases {
        f.yaw = yaw;
        f.pitch = pitch;
        let u = sky_uniforms(&mut f, tilt, sun, moon);
        let vector = |name: &str| -> [u32; 3] {
            let v = bits(&u, name);
            [v[0], v[1], v[2]]
        };
        assert_eq!(vector("sunPosition"), sun_at, "{sun:x}");
        assert_eq!(vector("moonPosition"), moon_at, "{sun:x}");
        assert_eq!(vector("upPosition"), up, "{sun:x}");
        let light = if day { sun_at } else { moon_at };
        assert_eq!(vector("shadowLightPosition"), light, "{sun:x}");
    }
}

/// At night the moon casts the shadows, here with `sunPathRotation = 30`: Iris 1.11.7 at
/// 16000 ticks (the moon at 324.4897°), the camera at (-556.5, 76.62, 212.5), whose
/// negative x keeps its sign in the remainder.
#[test]
fn the_moon_s_shadow_matrices_are_iris_to_the_last_bit() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut f = frame(&hud);
    f.camera = DVec3::new(-556.5, 75.0 + f64::from(1.62f32), 212.5);
    let u = sky_uniforms(&mut f, 30.0, 0x43107d5b, 0x43a23eae);
    let (o, one) = (0, 0x3f800000);
    assert_eq!(
        bits(&u, "shadowModelView"),
        [
            0x3f506307, o, 0x3f14b28c, o, 0xbf00c699, 0xbf000000, 0x3f3477e1, o, 0x3e94b28c,
            0xbf5db3d7, 0xbed06307, o, 0xbf9668fb, 0x3f1f7dac, 0xbf6f86e4, one
        ]
    );
    assert_eq!(
        bits(&u, "shadowModelViewInverse"),
        [
            0x3f506307, 0xbf00c699, 0x3e94b28c, o, o, 0xbf000000, 0xbf5db3d7, o, 0x3f14b28c,
            0x3f3477e1, 0xbed06307, o, 0x3fc00000, 0x3ec28f00, 0x3effffff, one
        ]
    );
    assert_eq!(float(&u, "sunAngle")[0].to_bits(), 0x3f26bf8b);
    assert_eq!(float(&u, "shadowAngle")[0].to_bits(), 0x3e1afe2e);
}

/// Between whole ticks of the timeline, Iris 1.11.7 turns `shadowModelView` by an angle made
/// from `shadowAngle`, not by the sky's own angle: read back by a probe pack of ours at 7297,
/// 7300 and 16000 ticks, and at 7303 with `sunPathRotation = 30`, the camera at
/// (13.5, 69.62, -13.5). The sky angles are vanilla's timeline at those ticks.
#[test]
fn the_shadow_matrices_turn_by_iris_s_angle_between_ticks() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut f = frame(&hud);
    f.camera = DVec3::new(13.5, 68.0 + f64::from(1.62f32), -13.5);
    let (o, z, one, minus) = (0, 0x80000000, 0x3f800000, 0xbf800000);
    let cases: [(f32, u32, u32, [u32; 16], [u32; 16]); 4] = [
        (
            0.0,
            0x415d5e10,
            0x4341d5e1,
            [
                0x3f789291, o, 0xbe74dfb0, o, 0x3e74dfb0, o, 0x3f789291, o, o, minus, z, o,
                0x3f223deb, 0x40200000, 0x3ef7034a, one,
            ],
            [
                0x3f789291, 0x3e74dfb0, o, o, o, o, minus, o, 0xbe74dfb0, 0x3f789291, z, o,
                0xbf000000, 0xbf1eb87f, 0x40200000, one,
            ],
        ),
        (
            0.0,
            0x415de96f,
            0x4341de97,
            [
                0x3f788940, o, 0xbe7576d1, o, 0x3e7576d1, o, 0x3f788940, o, o, minus, z, o,
                0x3f2250af, 0x40200000, 0x3ef6d1f4, one,
            ],
            [
                0x3f788940, 0x3e7576d1, o, o, o, o, minus, o, 0xbe7576d1, 0x3f788940, z, o,
                0xbeffffff, 0xbf1eb87f, 0x40200000, one,
            ],
        ),
        (
            0.0,
            0x43107d5b,
            0x43a23eae,
            [
                0x3f506307, o, 0x3f14b28c, o, 0xbf14b28c, z, 0x3f506307, o, o, minus, z, o,
                0x3d400268, 0x40200000, 0x3f4b8c94, one,
            ],
            [
                0x3f506307, 0xbf14b28c, o, o, o, z, minus, o, 0x3f14b28c, 0x3f506307, z, o,
                0xbf000000, 0xbf1eb880, 0x40200000, one,
            ],
        ),
        (
            30.0,
            0x415e74d7,
            0x4341e74d,
            [
                0x3f787fe8, o, 0xbe760e06, o, 0x3e5516f6, 0xbf000000, 0x3f5734fd, o, 0xbdf60e06,
                0xbf5db3d7, 0xbef87fe8, o, 0x3f6a2bc6, 0x3fed72ac, 0x3fcea5f8, one,
            ],
            [
                0x3f787fe8, 0x3e5516f6, 0xbdf60e06, o, o, 0xbf000000, 0xbf5db3d7, o, 0xbe760e06,
                0x3f5734fd, 0xbef87fe8, o, 0xbf000001, 0xbf1eb881, 0x40200000, one,
            ],
        ),
    ];
    for (tilt, sun, moon, view, inverse) in cases {
        let u = sky_uniforms(&mut f, tilt, sun, moon);
        assert_eq!(bits(&u, "shadowModelView"), view, "{sun:x}");
        assert_eq!(bits(&u, "shadowModelViewInverse"), inverse, "{sun:x}");
    }
}
