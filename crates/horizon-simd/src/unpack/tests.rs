use super::*;

fn make_u4_words(len: usize, modulus: u64, seed: u64) -> Vec<u64> {
    let mut words = vec![0u64; len.div_ceil(16)];
    let mut s = seed;
    for i in 0..len {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let nib = ((s >> 32) % modulus) & 0xF;
        words[i / 16] |= nib << ((i % 16) * 4);
    }
    // Put non-zero sentinel bits in unused padding nibbles of the final partial word so tests
    // prove padding nibbles are never read or range-checked.
    let rem = len % 16;
    if rem != 0 {
        let last = words.last_mut().unwrap();
        for slot in rem..16 {
            *last |= 0xFu64 << (slot * 4);
        }
    }
    words
}

fn make_u8_words(len: usize, seed: u64) -> Vec<u64> {
    let mut words = vec![0u64; len.div_ceil(8)];
    let mut s = seed;
    for i in 0..len {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let byte = (s >> 32) & 0xFF;
        words[i / 8] |= byte << ((i % 8) * 8);
    }
    let rem = len % 8;
    if rem != 0 {
        let last = words.last_mut().unwrap();
        for slot in rem..8 {
            *last |= 0xFFu64 << (slot * 8);
        }
    }
    words
}

#[test]
fn unpack_u4_to_u16_all_isas_bit_exact() {
    let lengths = [
        0usize, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 4096,
    ];
    for &len in &lengths {
        let words = make_u4_words(len, 16, 0xA5A5_1234_5678_9ABC ^ len as u64);
        let mut expected = vec![0xFFFFu16; len];
        unpack_u4_to_u16_with_isa(&words, &mut expected, Isa::Scalar);

        for isa in Isa::supported_list() {
            let mut got = vec![0xBEEFu16; len];
            unpack_u4_to_u16_with_isa(&words, &mut got, isa);
            assert_eq!(
                got, expected,
                "unpack_u4_to_u16 mismatch on {isa:?} len={len}"
            );
        }
    }
}

#[test]
fn unpack_u8_to_u16_all_isas_bit_exact() {
    let lengths = [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
    for &len in &lengths {
        let words = make_u8_words(len, 0xCAFE_BABE_DEAD_BEEF ^ len as u64);
        let mut expected = vec![0xFFFFu16; len];
        unpack_u8_to_u16_with_isa(&words, &mut expected, Isa::Scalar);

        for isa in Isa::supported_list() {
            let mut got = vec![0xBEEFu16; len];
            unpack_u8_to_u16_with_isa(&words, &mut got, isa);
            assert_eq!(
                got, expected,
                "unpack_u8_to_u16 mismatch on {isa:?} len={len}"
            );
        }
    }
}

#[test]
fn unpack_u4_mapped_u32_all_isas_bit_exact_and_snan_preserved() {
    let lengths = [0usize, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
    // Include signaling-NaN bit patterns (0x7F80_0001, 0xFF80_0001) to prove pure integer
    // registers never quiet sNaN bits.
    let full_map: Vec<u32> = (0..24u32)
        .map(|i| match i {
            0 => 0x7F80_0001,
            1 => 0xFF80_0001,
            2 => 0x0000_0000,
            3 => 0xFFFF_FFFF,
            _ => 0x1000_0000u32.wrapping_add(i.wrapping_mul(0x0103_070F)),
        })
        .collect();

    for map_len in (1..=16).chain([17, 24]) {
        let map = &full_map[..map_len];
        let modulus = map_len.min(16) as u64;
        for &len in &lengths {
            let words = make_u4_words(
                len,
                modulus,
                0x1357_9BDF_2468_ACE0 ^ (len as u64) ^ ((map_len as u64) << 16),
            );
            let mut expected = vec![0xDEAD_BEEFu32; len];
            unpack_u4_mapped_u32_with_isa(&words, map, &mut expected, Isa::Scalar);

            for isa in Isa::supported_list() {
                let mut got = vec![0xCAFE_BABEu32; len];
                unpack_u4_mapped_u32_with_isa(&words, map, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "unpack_u4_mapped_u32 mismatch on {isa:?} map_len={map_len} len={len}"
                );
            }
        }
    }
}

#[test]
fn unpack_u4_mapped_u32_empty_out_with_empty_map_is_noop() {
    for isa in Isa::supported_list() {
        let mut out = [];
        unpack_u4_mapped_u32_with_isa(&[], &[], &mut out, isa);
    }
}

#[test]
#[should_panic(expected = "index out of bounds")]
fn unpack_u4_mapped_u32_oob_panics_on_detected_isa() {
    let mut words = vec![0u64; 256];
    // Place nibble 12 at index 3000 with a 12-entry palette (valid indices 0..11).
    words[3000 / 16] |= 12u64 << ((3000 % 16) * 4);
    let map: Vec<u32> = (0..12).collect();
    let mut out = vec![0u32; 4096];
    unpack_u4_mapped_u32(&words, &map, &mut out);
}

#[test]
fn unpack_u4_mapped_u32_oob_panics_on_every_supported_isa() {
    // Test OOB in both the SIMD vector body (index 17) and the scalar tail (index 33),
    // across `map.len()` in 0, 1, 8, 12, 15.
    for (len, bad_idx, map_len) in [
        (4096usize, 0usize, 0usize),
        (4096, 17, 1),
        (4096, 2000, 8),
        (4096, 3000, 12),
        (4096, 4095, 15),
        (35, 33, 8),
        (35, 33, 12),
    ] {
        let mut words = vec![0u64; len.div_ceil(16)];
        let bad_nibble = (map_len as u64).min(15);
        words[bad_idx / 16] |= bad_nibble << ((bad_idx % 16) * 4);
        let map: Vec<u32> = (0..map_len as u32).collect();

        let panic_msg = |isa: Isa| -> String {
            let err = std::panic::catch_unwind(|| {
                let mut out = vec![0u32; len];
                unpack_u4_mapped_u32_with_isa(&words, &map, &mut out, isa);
            })
            .expect_err(&format!(
                "expected panic on {isa:?} for len={len} bad_idx={bad_idx} map_len={map_len}"
            ));
            err.downcast_ref::<String>()
                .cloned()
                .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| panic!("non-string panic payload on {isa:?}"))
        };
        let scalar_msg = panic_msg(Isa::Scalar);
        for isa in Isa::supported_list() {
            assert_eq!(
                panic_msg(isa),
                scalar_msg,
                "panic message mismatch on {isa:?} for len={len} bad_idx={bad_idx} map_len={map_len}"
            );
        }
    }
}

#[test]
fn unpack_u4_mapped_u16_all_isas_bit_exact() {
    let lengths = [0usize, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
    let full_map: Vec<u16> = (0..24u16)
        .map(|i| match i {
            0 => 0x0000,
            1 => 0xFFFF,
            2 => 0x8001,
            3 => 0x7FFE,
            _ => 0x1000u16.wrapping_add(i.wrapping_mul(0x037F)),
        })
        .collect();

    for map_len in (1..=16).chain([17, 24]) {
        let map = &full_map[..map_len];
        let modulus = map_len.min(16) as u64;
        for &len in &lengths {
            let words = make_u4_words(
                len,
                modulus,
                0x2468_ACE0_1357_9BDF ^ (len as u64) ^ ((map_len as u64) << 16),
            );
            let mut expected = vec![0xDEADu16; len];
            unpack_u4_mapped_u16_with_isa(&words, map, &mut expected, Isa::Scalar);

            for isa in Isa::supported_list() {
                let mut got = vec![0xBEEFu16; len];
                unpack_u4_mapped_u16_with_isa(&words, map, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "unpack_u4_mapped_u16 mismatch on {isa:?} map_len={map_len} len={len}"
                );
            }
        }
    }
}

#[test]
fn unpack_u4_mapped_u16_empty_out_with_empty_map_is_noop() {
    for isa in Isa::supported_list() {
        let mut out = [];
        unpack_u4_mapped_u16_with_isa(&[], &[], &mut out, isa);
    }
}

#[test]
fn unpack_u4_mapped_u16_oob_panics_on_every_supported_isa() {
    for (len, bad_idx, map_len) in [
        (4096usize, 0usize, 0usize),
        (4096, 17, 1),
        (4096, 2000, 8),
        (4096, 3000, 12),
        (4096, 4095, 15),
        (35, 33, 8),
        (35, 33, 12),
    ] {
        let mut words = vec![0u64; len.div_ceil(16)];
        let bad_nibble = (map_len as u64).min(15);
        words[bad_idx / 16] |= bad_nibble << ((bad_idx % 16) * 4);
        let map: Vec<u16> = (0..map_len as u16).collect();

        let panic_msg = |isa: Isa| -> String {
            let err = std::panic::catch_unwind(|| {
                let mut out = vec![0u16; len];
                unpack_u4_mapped_u16_with_isa(&words, &map, &mut out, isa);
            })
            .expect_err(&format!(
                "expected panic on {isa:?} for len={len} bad_idx={bad_idx} map_len={map_len}"
            ));
            err.downcast_ref::<String>()
                .cloned()
                .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| panic!("non-string panic payload on {isa:?}"))
        };
        let scalar_msg = panic_msg(Isa::Scalar);
        for isa in Isa::supported_list() {
            assert_eq!(
                panic_msg(isa),
                scalar_msg,
                "u16 panic message mismatch on {isa:?} for len={len} bad_idx={bad_idx} map_len={map_len}"
            );
        }
    }
}

#[test]
fn scan_u4_plane_hits_all_isas_bit_exact() {
    let lut: [u8; 16] = [
        0x00, 0x3F, 0x01, 0x02, 0x0C, 0x15, 0x2A, 0x7F, 0x80, 0xFF, 0x04, 0x08, 0x10, 0x20, 0x40,
        0x55,
    ];
    // Dense random, all-zero rem, single-column rem, and alternating partial rem patterns.
    let random_words: [u64; 16] = make_u4_words(256, 16, 0x4242_CAFE_1337_BEEF)
        .try_into()
        .unwrap();
    let all_zero_words = [0u64; 16];
    let all_f_words = [u64::MAX; 16];

    let mut sparse_rem = [0u8; 256];
    for col in [
        0usize, 1, 15, 16, 31, 32, 63, 64, 127, 128, 191, 192, 254, 255,
    ] {
        sparse_rem[col] = 0x3F;
    }
    let mut mixed_rem = [0u8; 256];
    for (i, slot) in mixed_rem.iter_mut().enumerate() {
        *slot = if i % 5 == 0 {
            0
        } else {
            ((i as u8).wrapping_mul(37) ^ 0x5A) & 0x7F
        };
    }

    let cases: &[(&str, [u64; 16], [u8; 256])] = &[
        ("dense_full_rem", random_words, [0x3F; 256]),
        ("dense_all_zero_rem", random_words, [0x00; 256]),
        ("dense_sparse_rem", random_words, sparse_rem),
        ("dense_mixed_rem", random_words, mixed_rem),
        ("all_air_full_rem", all_zero_words, [0xFF; 256]),
        ("all_opaque_mixed_rem", all_f_words, mixed_rem),
    ];

    for &(label, words, rem) in cases {
        let mut expected_hits = [0xAAu8; 256];
        let expected_bits =
            scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut expected_hits, Isa::Scalar);

        // Verify bitmask consistency with hits_out.
        for (col, &h) in expected_hits.iter().enumerate() {
            let bit = (expected_bits[col >> 6] >> (col & 63)) & 1;
            assert_eq!(
                bit != 0,
                h != 0,
                "{label}: scalar bitmask inconsistency at col={col}"
            );
        }

        for isa in Isa::supported_list() {
            let mut got_hits = [0x55u8; 256];
            let got_bits = scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut got_hits, isa);
            assert_eq!(
                got_bits, expected_bits,
                "{label}: hit bitmask mismatch on {isa:?}"
            );
            assert_eq!(
                got_hits, expected_hits,
                "{label}: hits_out mismatch on {isa:?}"
            );
        }
    }

    // Single-column impulse sweep across every column 0..256 and nibble 0..16.
    for col in 0..256usize {
        let mut words = [0u64; 16];
        let nib = ((col % 15) + 1) as u64; // non-zero lut entry
        words[col / 16] = nib << ((col % 16) * 4);
        let mut rem = [0u8; 256];
        rem[col] = 0xFF;
        let mut expected_hits = [0u8; 256];
        let expected_bits =
            scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut expected_hits, Isa::Scalar);
        assert_eq!(expected_bits[col >> 6], 1u64 << (col & 63));
        for isa in Isa::supported_list() {
            let mut got_hits = [0xFFu8; 256];
            let got_bits = scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut got_hits, isa);
            assert_eq!(got_bits, expected_bits, "impulse col={col} on {isa:?}");
            assert_eq!(got_hits, expected_hits, "impulse hits col={col} on {isa:?}");
        }
    }
}

#[test]
fn scan_u4_section_heights_all_isas_bit_exact() {
    let words: [u64; 256] = make_u4_words(4096, 16, 0x7777_8888_9999_AAAA)
        .try_into()
        .unwrap();
    let lut: [u8; 16] = [
        0x00, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x3F, 0x15, 0x2A, 0x03, 0x0C, 0x30, 0x07,
        0x7F,
    ];
    for map_count in [1usize, 4, 6, 7] {
        let full_mask = ((1u16 << map_count) - 1) as u8;
        let mut init_rem = [full_mask; 256];
        // Leave some columns partially resolved before entering the section.
        for (i, slot) in init_rem.iter_mut().enumerate() {
            if i % 11 == 0 {
                *slot = 0;
            } else if i % 7 == 0 {
                *slot &= 0x55;
            }
        }
        let mut init_remaining = [0u16; 7];
        for &r in &init_rem {
            for m in 0..map_count {
                if (r & (1u8 << m)) != 0 {
                    init_remaining[m] += 1;
                }
            }
        }
        let mut masked_lut = lut;
        for entry in &mut masked_lut {
            *entry &= full_mask;
        }

        let mut ref_rem = init_rem;
        let mut ref_heights = [[u16::MAX; 256]; 7];
        let mut ref_remaining = init_remaining;
        scan_u4_section_heights_with_isa(
            &words,
            &masked_lut,
            129,
            map_count,
            &mut ref_rem,
            &mut ref_heights,
            &mut ref_remaining,
            Isa::Scalar,
        );

        for isa in Isa::supported_list() {
            let mut rem = init_rem;
            let mut heights = [[u16::MAX; 256]; 7];
            let mut remaining = init_remaining;
            scan_u4_section_heights_with_isa(
                &words,
                &masked_lut,
                129,
                map_count,
                &mut rem,
                &mut heights,
                &mut remaining,
                isa,
            );
            assert_eq!(
                rem, ref_rem,
                "rem mismatch on {isa:?} map_count={map_count}"
            );
            assert_eq!(
                heights, ref_heights,
                "heights mismatch on {isa:?} map_count={map_count}"
            );
            assert_eq!(
                remaining, ref_remaining,
                "remaining mismatch on {isa:?} map_count={map_count}"
            );
        }
    }
}

#[test]
fn unpack_u4_to_u32_all_isas_bit_exact() {
    let lengths = [
        0usize, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 4096,
    ];
    for &len in &lengths {
        let words = make_u4_words(len, 16, 0x5A5A_F0F0_1234_5678 ^ len as u64);
        let mut expected = vec![u32::MAX; len];
        unpack_u4_to_u32_with_isa(&words, &mut expected, Isa::Scalar);

        for isa in Isa::supported_list() {
            let mut got = vec![0xDEAD_BEEFu32; len];
            unpack_u4_to_u32_with_isa(&words, &mut got, isa);
            assert_eq!(
                got, expected,
                "unpack_u4_to_u32 mismatch on {isa:?} len={len}"
            );
        }
    }
}

#[test]
fn unpack_u8_to_u32_all_isas_bit_exact() {
    let lengths = [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
    for &len in &lengths {
        let words = make_u8_words(len, 0x0F0F_A5A5_DEAD_BEEF ^ len as u64);
        let mut expected = vec![u32::MAX; len];
        unpack_u8_to_u32_with_isa(&words, &mut expected, Isa::Scalar);

        for isa in Isa::supported_list() {
            let mut got = vec![0xCAFE_BABEu32; len];
            unpack_u8_to_u32_with_isa(&words, &mut got, isa);
            assert_eq!(
                got, expected,
                "unpack_u8_to_u32 mismatch on {isa:?} len={len}"
            );
        }
    }
}

#[test]
fn unpack_u32_short_words_panics_on_every_isa() {
    for isa in Isa::supported_list() {
        assert!(
            std::panic::catch_unwind(|| {
                let mut out = [0u32; 17];
                unpack_u4_to_u32_with_isa(&[0u64; 1], &mut out, isa);
            })
            .is_err(),
            "unpack_u4_to_u32 must panic on short words ({isa:?})"
        );
        assert!(
            std::panic::catch_unwind(|| {
                let mut out = [0u32; 9];
                unpack_u8_to_u32_with_isa(&[0u64; 1], &mut out, isa);
            })
            .is_err(),
            "unpack_u8_to_u32 must panic on short words ({isa:?})"
        );
    }
}
