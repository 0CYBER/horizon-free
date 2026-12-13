use super::{Dragon, Phase};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_protocol::entity_data::{Value, serializer};

/// `Mob.addAdditionalSaveData` always writes `LeftHanded`, and
/// `Mob.readAdditionalSaveData` reads it with default `false`.
#[test]
fn dragon_left_handed_round_trips_through_nbt() {
    let mut d = Dragon::new(Vec3::new(0.0, 70.0, 0.0), 0.0, 1);
    d.phase = Phase::Hover { target: None };
    assert!(!d.left_handed);

    let default_tag = d.to_nbt([1, 2, 3, 4], None);
    assert_eq!(default_tag.get("LeftHanded"), Some(&Tag::Byte(0)));
    assert!(!Dragon::from_nbt(&default_tag, 0).unwrap().left_handed);

    d.left_handed = true;
    let saved = d.to_nbt([1, 2, 3, 4], None);
    assert_eq!(saved.get("LeftHanded"), Some(&Tag::Byte(1)));
    assert!(Dragon::from_nbt(&saved, 0).unwrap().left_handed);

    let mut bare = saved.clone();
    if let Tag::Compound(fields) = &mut bare {
        fields.remove(&"LeftHanded".into());
    }
    assert!(!Dragon::from_nbt(&bare, 0).unwrap().left_handed);
}

/// `Mob.finalizeSpawn` draws `triangle(0, 0.11485)` then `nextFloat() < 0.05F`,
/// `Dragon::lan_meta` packs `no_ai | (left_handed << 1) | (aggressive << 2)`
/// into a single `Mob.DATA_MOB_FLAGS_ID` (index 15) byte, and
/// `Dragon::apply_remote_data` restores all three bits.
#[test]
fn dragon_finalize_left_handed_and_packed_mob_flags_sync() {
    let seed_for = |want_left: bool| -> i64 {
        (0_i64..10_000)
            .find(|&seed| {
                let mut rng = LegacyRandom::new(seed);
                let _ = rng.triangle(0.0, 0.114_850_000_000_000_01);
                (rng.next_float() < 0.05) == want_left
            })
            .expect("seed within 10_000 draws")
    };
    for want_left in [true, false] {
        let mut rng = LegacyRandom::new(seed_for(want_left));
        assert_eq!(Dragon::finalize_spawn_left_handed(&mut rng), want_left);
    }

    let cases = [
        (false, false, false, None),
        (true, false, false, Some(1)),
        (false, true, false, Some(2)),
        (false, false, true, Some(4)),
        (true, true, false, Some(3)),
        (true, false, true, Some(5)),
        (false, true, true, Some(6)),
        (true, true, true, Some(7)),
    ];
    for (no_ai, left_handed, aggressive, expected_byte) in cases {
        let mut d = Dragon::new(Vec3::new(0.0, 70.0, 0.0), 0.0, 1);
        d.no_ai = no_ai;
        d.left_handed = left_handed;
        d.aggressive = aggressive;
        let meta = d.lan_meta(false);
        let flag_entries: Vec<_> = meta
            .iter()
            .filter(|(idx, _, _)| *idx == 15)
            .cloned()
            .collect();
        match expected_byte {
            None => assert!(flag_entries.is_empty()),
            Some(byte) => {
                assert_eq!(
                    flag_entries,
                    vec![(15, serializer::BYTE, Value::Byte(byte))]
                );
            }
        }

        let mut remote = Dragon::new(Vec3::new(0.0, 70.0, 0.0), 0.0, 1);
        if let Some(byte) = expected_byte {
            remote.apply_remote_data(&[(15, serializer::BYTE, Value::Byte(byte))]);
        } else {
            remote.apply_remote_data(&[(15, serializer::BYTE, Value::Byte(7))]);
            remote.apply_remote_data(&[(15, serializer::BYTE, Value::Byte(0))]);
        }
        assert_eq!(remote.no_ai, no_ai);
        assert_eq!(remote.left_handed, left_handed);
        assert_eq!(remote.aggressive, aggressive);
    }
}
