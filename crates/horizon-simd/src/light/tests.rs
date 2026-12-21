use super::*;

fn reference_sky_scan(
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    origin: ChunkOrigin,
    start_y: usize,
    tables: SkyTables<'_>,
) -> usize {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = origin;
    let SkyTables {
        block_masks,
        types,
        down_bit,
    } = tables;
    if start_y == 0 {
        for lz in 0..16 {
            let start = (z_base + lz) * region_w + x_base;
            lowest[start..start + 16].fill(0);
        }
        return 0;
    }
    let y_stride = region_w * region_w;
    let mut max_lowest = 0usize;
    for lz in 0..16 {
        let z = z_base + lz;
        for lx in 0..16 {
            let x = x_base + lx;
            let col = z * region_w + x;
            let mut y = start_y;
            let mut p = start_y * y_stride + col;
            while y > 0 {
                let next_p = p - y_stride;
                let top = states[p];
                let bottom = states[next_p];
                let occluded = (bottom & 0xF) != 0
                    || ((top | bottom) >= 16
                        && (block_masks[(top >> 4) as usize * types + (bottom >> 4) as usize]
                            & down_bit)
                            != 0);
                if occluded {
                    break;
                }
                y -= 1;
                p = next_p;
                light[p] |= 0xF0;
            }
            lowest[col] = y as i32;
            max_lowest = max_lowest.max(y);
        }
    }
    max_lowest
}

#[test]
fn or_byte_slice_all_isas_bit_exact() {
    for len in [
        0usize, 1, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 4096, 36864,
    ] {
        let init: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) & 0x0F) as u8).collect();
        for mask in [0x00u8, 0xF0, 0x0F, 0xA5, 0xFF] {
            let mut expected = init.clone();
            for b in &mut expected {
                *b |= mask;
            }
            for isa in Isa::supported_list() {
                let mut got = init.clone();
                or_byte_slice_with_isa(&mut got, mask, isa);
                assert_eq!(got, expected, "or_byte_slice mismatch on {isa:?} len={len}");
            }
        }
    }
}

#[test]
fn or_chunk_layers_16x16_all_isas_bit_exact() {
    const W: usize = 48;
    const H: usize = 64;
    let init: Vec<u8> = (0..W * W * H)
        .map(|i| ((i * 19 + 3) & 0x0F) as u8)
        .collect();
    for (x_base, z_base, y_start, y_end) in [
        (0usize, 0usize, 0usize, 0usize),
        (0, 0, 16, 48),
        (16, 16, 0, 64),
        (32, 32, 47, 64),
        (16, 32, 63, 64),
    ] {
        let mut expected = init.clone();
        for y in y_start..y_end {
            for lz in 0..16 {
                let row = y * (W * W) + (z_base + lz) * W + x_base;
                for b in &mut expected[row..row + 16] {
                    *b |= 0xF0;
                }
            }
        }
        for isa in Isa::supported_list() {
            let mut got = init.clone();
            or_chunk_layers_16x16_with_isa(
                &mut got,
                ChunkOrigin {
                    region_w: W,
                    x_base,
                    z_base,
                },
                y_start..y_end,
                0xF0,
                isa,
            );
            assert_eq!(got, expected, "or_chunk_layers_16x16 mismatch on {isa:?}");
        }
    }
}

#[test]
fn scatter_narrow_section_u32_to_u16_all_isas_bit_exact() {
    const W: usize = 48;
    const H: usize = 32;
    for pattern in [0u32, 1, 2, 3] {
        let mut src = Box::new([0u32; 4096]);
        for i in 0..4096 {
            let low = match i % 5 {
                0 => 0x0000,
                1 => 0x7FFF,
                2 => 0x8000,
                3 => 0xFFFF,
                _ => ((i * 257 + 13) & 0xFFFF) as u32,
            };
            let high = match pattern {
                0 => 0, // no emitters
                1 => {
                    if i == 0 || i == 4095 {
                        14 << 16
                    } else {
                        0
                    }
                } // sparse emitters
                2 => {
                    if i % 17 == 0 {
                        1 << 20
                    } else {
                        0
                    }
                } // dynamic-only high bit
                _ => ((i % 16) as u32) << 16 | (if i % 3 == 0 { 1 << 20 } else { 0 }), // dense
            };
            src[i] = high | low;
        }
        let init_states = vec![0xBEEFu16; W * W * H];
        let mut ref_states = init_states.clone();
        let mut ref_masks = [0xFFFFu16; 256];
        let ref_any = scatter_narrow_section_u32_to_u16_with_isa(
            &src,
            &mut ref_states,
            SectionOrigin {
                region_w: W,
                x_base: 16,
                y_base: 16,
                z_base: 32,
            },
            &mut ref_masks,
            Isa::Scalar,
        );

        for isa in Isa::supported_list() {
            let mut got_states = init_states.clone();
            let mut got_masks = [0xAAAAu16; 256];
            let got_any = scatter_narrow_section_u32_to_u16_with_isa(
                &src,
                &mut got_states,
                SectionOrigin {
                    region_w: W,
                    x_base: 16,
                    y_base: 16,
                    z_base: 32,
                },
                &mut got_masks,
                isa,
            );
            assert_eq!(
                got_any, ref_any,
                "any_emit mismatch on {isa:?} pat={pattern}"
            );
            assert_eq!(
                got_masks, ref_masks,
                "emit_masks mismatch on {isa:?} pat={pattern}"
            );
            assert_eq!(
                got_states, ref_states,
                "states mismatch on {isa:?} pat={pattern}"
            );
        }
    }
}

#[test]
fn scan_sky_chunk_16x16_all_isas_bit_exact_across_edge_cases() {
    const W: usize = 48;
    const SECTIONS: usize = 6;
    const H: usize = SECTIONS * 16;
    // 4 shape types:
    // 0 = unshaped
    // 1 = bottom slab (blocks Down when `top` == 1)
    // 2 = top slab (blocks Down when `bottom` == 2)
    // 3 = partial stair (blocks Down only when paired with type 3 or type 1/2)
    let types = 4usize;
    let down_bit = 1u8;
    let mut block_masks = vec![0u8; types * types];
    for a in 0..types {
        for b in 0..types {
            let occludes = a == 1 || b == 2 || (a == 3 && b == 3);
            if occludes {
                block_masks[a * types + b] = down_bit;
            }
        }
    }

    // Build diverse terrain exercising:
    // - Section 5 (y=80..96): ceiling shaped bottom-slab at y=95 & y=80 (top-of-section & bottom-of-section!)
    // - Section 4 (y=64..80): all-sky-transparent below shaped section 5!
    // - Section 3 (y=48..64): shaped top-slab at y=63 (top-of-section upward-occluding!) + stairs + sparse damp
    // - Section 2 (y=32..48): unshaped with varying dampening (1, 2, 15) below shaped section 3!
    // - Section 1 (y=16..32): all-sky-transparent below unshaped section 2
    // - Section 0 (y=0..16): unshaped solid floor with holes reaching y=0
    let mut states = vec![0u16; W * W * H];
    let mut set_state = |x: usize, y: usize, z: usize, v: u16| {
        states[y * (W * W) + z * W + x] = v;
    };

    let (x_base, z_base) = (16usize, 16usize);
    for lz in 0..16 {
        for lx in 0..16 {
            let x = x_base + lx;
            let z = z_base + lz;
            // Section 5: shaped blocks including y=95 (world ceiling) and y=80 (section floor)
            if lx == 1 && lz == 0 {
                set_state(x, 95, z, 1 << 4); // bottom slab at y=95 blocks y=95->94
            }
            if lx == 2 && lz < 8 {
                set_state(x, 80, z, 1 << 4); // bottom slab at y=80 blocks entry into transparent sec 4!
            }
            if lx == 3 && lz == 3 {
                set_state(x, 85, z, 2 << 4); // top slab at y=85 blocks y=86->85
            }
            // Section 3: shaped top-slab at y=63 (top-of-section), paired stairs at y=55/54
            if lx == 4 {
                set_state(x, 63, z, 2 << 4);
            }
            if lx == 5 {
                set_state(x, 55, z, 3 << 4);
                if lz % 2 == 0 {
                    set_state(x, 54, z, 3 << 4); // paired stair occludes; unpaired passes!
                }
            }
            if lx == 6 && lz == 7 {
                set_state(x, 48, z, 1 << 4); // bottom slab at bottom of sec 3 blocks entry to unshaped sec 2!
            }
            // Section 2: unshaped dampening
            if (7..=12).contains(&lx) && lz % 3 != 0 {
                set_state(x, 32 + ((lx + lz) % 16), z, ((lx % 15) as u16).max(1));
            }
            // Section 0: floor with some open shafts down to y=0
            if lx != 15 && (lx + lz) % 4 != 0 {
                set_state(x, (lx + lz) % 10, z, 15);
            }
        }
    }

    // Compute exact section flags for the populated chunk.
    let mut flags = [0u8; SECTIONS];
    for (si, flag) in flags.iter_mut().enumerate() {
        let mut low16_or = 0u16;
        for ly in 0..16 {
            let y = si * 16 + ly;
            for lz in 0..16 {
                let row = y * (W * W) + (z_base + lz) * W + x_base;
                for &s in &states[row..row + 16] {
                    low16_or |= s;
                }
            }
        }
        if low16_or == 0 {
            *flag = SECTION_ALL_SKY_TRANSPARENT;
        } else if (low16_or & 0xFFF0) != 0 {
            *flag = SECTION_ANY_SHAPED;
        }
    }
    assert_eq!(flags[4], SECTION_ALL_SKY_TRANSPARENT);
    assert_eq!(flags[1], SECTION_ALL_SKY_TRANSPARENT);
    assert_eq!(flags[2], 0);
    assert_eq!(flags[5], SECTION_ANY_SHAPED);
    assert_eq!(flags[3], SECTION_ANY_SHAPED);

    // Preserve pre-existing block-light low nibbles.
    let init_light: Vec<u8> = (0..W * W * H).map(|i| (i % 16) as u8).collect();
    let init_lowest = vec![-1i32; W * W];

    // Test every interesting `start_y`: 0, 1, 16, 48, 64, 80, and ceiling `H - 1` (95).
    for start_y in [0usize, 1, 16, 32, 48, 64, 80, H - 1] {
        let mut ref_light = init_light.clone();
        let mut ref_lowest = init_lowest.clone();
        let ref_max = reference_sky_scan(
            &states,
            &mut ref_light,
            &mut ref_lowest,
            ChunkOrigin {
                region_w: W,
                x_base,
                z_base,
            },
            start_y,
            SkyTables {
                block_masks: &block_masks,
                types,
                down_bit,
            },
        );

        for isa in Isa::supported_list() {
            let mut got_light = init_light.clone();
            let mut got_lowest = init_lowest.clone();
            let got_max = scan_sky_chunk_16x16_with_isa(
                &states,
                &mut got_light,
                &mut got_lowest,
                SkyScanRegion {
                    origin: ChunkOrigin {
                        region_w: W,
                        x_base,
                        z_base,
                    },
                    start_y,
                    section_flags: &flags,
                },
                SkyTables {
                    block_masks: &block_masks,
                    types,
                    down_bit,
                },
                isa,
            );
            assert_eq!(
                got_max, ref_max,
                "max_lowest mismatch on {isa:?} start_y={start_y}"
            );
            assert_eq!(
                got_lowest, ref_lowest,
                "lowest mismatch on {isa:?} start_y={start_y}"
            );
            assert_eq!(
                got_light, ref_light,
                "light mismatch on {isa:?} start_y={start_y}"
            );
        }
    }
}

#[test]
fn geometry_overflow_is_rejected_on_all_isas() {
    let wrapping_origin = ChunkOrigin {
        region_w: 16,
        x_base: usize::MAX - 15,
        z_base: 0,
    };
    let wrapping_section = SectionOrigin {
        region_w: 16,
        x_base: usize::MAX - 15,
        y_base: 0,
        z_base: 0,
    };
    let src = [0u32; 4096];
    let flags = [SECTION_ALL_SKY_TRANSPARENT; 2];
    let tables = SkyTables {
        block_masks: &[0u8; 4],
        types: 2,
        down_bit: 1,
    };

    for isa in Isa::supported_list() {
        let mut dst = vec![0u8; 4096];
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            or_chunk_layers_16x16_with_isa(&mut dst, wrapping_origin, 0..1, 0xF0, isa);
        }));
        assert!(
            res.is_err(),
            "or_chunk_layers_16x16 accepted wrapping x_base on {isa:?}"
        );

        let mut states = vec![0u16; 4096];
        let mut emit_masks = [0u16; 256];
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = scatter_narrow_section_u32_to_u16_with_isa(
                &src,
                &mut states,
                wrapping_section,
                &mut emit_masks,
                isa,
            );
        }));
        assert!(
            res.is_err(),
            "scatter_narrow_section_u32_to_u16 accepted wrapping x_base on {isa:?}"
        );

        let mut light = vec![0u8; 4096];
        let mut lowest = vec![0i32; 256];
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = scan_sky_chunk_16x16_with_isa(
                &states,
                &mut light,
                &mut lowest,
                SkyScanRegion {
                    origin: wrapping_origin,
                    start_y: 1,
                    section_flags: &flags,
                },
                tables,
                isa,
            );
        }));
        assert!(
            res.is_err(),
            "scan_sky_chunk_16x16 accepted wrapping x_base on {isa:?}"
        );
    }
}
