use super::*;

/// `Shulker.readAdditionalSaveData`: `AttachFace` is
/// `Direction.LEGACY_ID_CODEC` (`from3DDataValue` wraps the id through
/// `abs(id % 6)`), while `Peek` and `Color` are raw `getByteOr` bytes. The
/// load clamped all three to their setters' ranges instead.
#[test]
fn a_shulker_reads_its_face_and_lid_bytes_like_vanilla() {
    use crate::entity_nbt::mob_from_nbt;
    use horizon_core::nbt::Tag;
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = std::sync::Arc::make_mut(&mut kind);
    k.id = "minecraft:shulker".into();
    k.species = Species::Shulker;
    let types = [("minecraft:shulker".into(), kind)].into();
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:shulker".into())),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(0.0f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
                Tag::Double(0.0f64.to_bits()),
            ]),
        ),
        ("AttachFace", Tag::Byte(7)),
        ("Peek", Tag::Byte(-1)),
        ("Color", Tag::Byte(-1)),
    ]);
    let m = mob_from_nbt(&tag, &types, 1, None).unwrap();
    assert_eq!(m.extra.variant3, 1, "abs(7 % 6) is up");
    assert_eq!(m.extra.counter, -1, "the peek byte is kept");
    assert_eq!(m.extra.color, 255, "the color byte is kept");
    assert_eq!(
        texture(&m),
        "entity/shulker/shulker_white",
        "DyeColor.byId(-1)"
    );
}
