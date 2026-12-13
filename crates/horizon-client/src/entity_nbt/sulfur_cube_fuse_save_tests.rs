use super::*;
use crate::mobs::Species;

fn sulfur_types() -> HashMap<String, Arc<MobType>> {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let ty = Arc::make_mut(&mut kind);
    ty.id = "minecraft:sulfur_cube".into();
    ty.species = Species::SulfurCube;
    HashMap::from([("minecraft:sulfur_cube".to_owned(), kind)])
}

/// Vanilla 26.3 `SulfurCube.readAdditionalSaveData` reads `fuse` verbatim
/// (default -1) and never touches `Invulnerable` — only `primeTime` during
/// play sets it. A chunk load, `/summon` with NBT and `/data merge entity`
/// all land here, and the save writes both back as they were loaded.
#[test]
fn a_loaded_sulfur_cube_preserves_its_fuse_and_invulnerable_flag() {
    let types = sulfur_types();
    for (fuse, invulnerable) in [(-50, false), (40, false), (40, true), (-1, false)] {
        let raw = Tag::compound([
            ("id", string("minecraft:sulfur_cube")),
            ("Pos", doubles(&[1.5, 200.0, 4.5])),
            ("Health", Tag::Float(8.0_f32.to_bits())),
            ("fuse", Tag::Int(fuse)),
            ("Invulnerable", Tag::Byte(i8::from(invulnerable))),
        ]);
        let mob = mob_from_nbt(&raw, &types, 92, None).unwrap();
        assert_eq!(
            crate::mobs::sulfur_cube::fuse(&mob),
            fuse,
            "loaded fuse {fuse}"
        );
        assert_eq!(
            crate::mobs::sulfur_cube::primed(&mob),
            fuse >= 0,
            "loaded fuse {fuse}"
        );
        assert_eq!(mob.invulnerable_flag, invulnerable, "loaded fuse {fuse}");
        let saved = mob_to_nbt(&mob, [92, 0, 0, 1], None, None, |_| None);
        assert_eq!(saved.get("fuse"), Some(&Tag::Int(fuse)), "saved fuse");
        assert_eq!(
            saved.get("Invulnerable"),
            Some(&Tag::Byte(i8::from(invulnerable))),
            "saved fuse {fuse}"
        );
    }
}
