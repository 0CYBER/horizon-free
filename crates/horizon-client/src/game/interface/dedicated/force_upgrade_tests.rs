use super::{ForceUpgrade, capture_log, force_upgrade_existing_world};
use horizon_core::nbt::{Limits, NamedTag, Tag};
use horizon_core::position::ChunkPos;
use horizon_world::compression::Compression;
use horizon_world::region::{ChunkRecord, RegionFile};

/// `Main.main` with `--forceUpgrade`: every chunk of an existing world is brought to the current
/// DataVersion before the server starts, with `Main.forceUpgrade`'s log lines.
#[test]
fn force_upgrade_rewrites_old_chunks_before_the_server_starts() {
    let dir = std::env::temp_dir().join(format!("horizon-force-upgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    horizon_client::save::write_dat(
        &dir.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("version", Tag::Int(19133)),
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
            ]),
        )]),
    )
    .unwrap();
    let file = dir.join("dimensions/minecraft/overworld/entities/r.0.0.mca");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let chunk = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(4000)),
            ("Position", Tag::IntArray(vec![0, 0])),
            ("Entities", Tag::List(vec![])),
        ]),
    };
    let record = ChunkRecord::from_nbt(&chunk, Compression::Zlib, 1, Limits::default()).unwrap();
    RegionFile::open_writable(&file, true)
        .unwrap()
        .write(ChunkPos::new(0, 0), &record)
        .unwrap();

    let upgrade = ForceUpgrade::requested(true, false, false).unwrap();
    let lock = horizon_client::save::SessionLock::acquire(&dir).unwrap();
    let lines = capture_log(|| force_upgrade_existing_world(&dir, upgrade, &lock).unwrap());

    let saved = RegionFile::open(&file)
        .unwrap()
        .read(ChunkPos::new(0, 0))
        .unwrap()
        .unwrap()
        .nbt(Limits::default())
        .unwrap()
        .tag;
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        saved.get("DataVersion"),
        Some(&Tag::Int(horizon_world::WORLD_DATA_VERSION))
    );
    assert_eq!(
        lines.first().map(String::as_str),
        Some("Forcing world upgrade!")
    );
}

#[test]
fn force_upgrade_refuses_native_world() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-force-upgrade-native-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    horizon_client::save::Level::default()
        .write_new_native(&dir)
        .unwrap();
    let upgrade = ForceUpgrade::requested(true, false, false).unwrap();
    let lock = horizon_client::save::SessionLock::acquire(&dir).unwrap();
    let error = force_upgrade_existing_world(&dir, upgrade, &lock)
        .expect_err("native world should refuse --forceUpgrade");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        error.to_string().contains("native Horizon chunk storage"),
        "{error}"
    );
}

#[test]
fn feature_seed_salt_property_parses_decimal_hex_and_rejects_garbage() {
    use super::parse_feature_seed_salt;
    assert_eq!(parse_feature_seed_salt(None), Ok(0));
    assert_eq!(parse_feature_seed_salt(Some("   ")), Ok(0));
    assert_eq!(parse_feature_seed_salt(Some("-42")), Ok(-42));
    assert_eq!(
        parse_feature_seed_salt(Some("0x5A17BEEF12345678")),
        Ok(0x5A17_BEEF_1234_5678_u64 as i64)
    );
    assert_eq!(
        parse_feature_seed_salt(Some("18446744073709551615")),
        Ok(-1)
    );
    assert!(parse_feature_seed_salt(Some("not-a-salt")).is_err());
}
