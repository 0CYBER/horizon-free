//! Exercise both disk stores through SaveDir, dropping every handle before reload.
use horizon_chunk_native::factory;
use horizon_client_lib::save::{Level, LevelShape, SaveDir, WorldStorageFormat};
use horizon_core::nbt::Tag;

#[test]
fn rejected_entities_keep_their_previous_versions_and_do_not_block_neighbours() {
    for store in [WorldStorageFormat::Anvil, WorldStorageFormat::Native] {
        let root = tempfile::tempdir().unwrap();
        let shape = LevelShape::OVERWORLD;
        if store == WorldStorageFormat::Native {
            Level::default().write_new_native(root.path()).unwrap();
        }
        let open = || {
            let path = root.path().to_path_buf();
            match store {
                WorldStorageFormat::Anvil => SaveDir::new(path, shape),
                WorldStorageFormat::Native => {
                    let backend = factory()(&path, &path, shape).unwrap().unwrap();
                    SaveDir::with_backend(path, shape, backend)
                }
            }
        };
        let version = |n| vec![Tag::compound([("version", Tag::Int(n))])];
        let save = open();
        save.save_entities((0..5).map(|x| ((x, 7), version(x))).collect())
            .unwrap();
        let invalid = vec![Tag::compound([("invalid", Tag::End)])];
        let error = save
            .save_entities(vec![
                ((0, 7), version(10)),
                ((1, 7), invalid.clone()),
                ((2, 7), version(12)),
                ((3, 7), vec![Tag::End]),
                ((4, 7), Vec::new()),
            ])
            .unwrap_err()
            .to_string();
        let (first, second) = error.split_once("; ").unwrap();
        assert!(
            first.contains("entities record 1,7") && first.contains("named value"),
            "{error}"
        );
        assert!(
            second.contains("entities record 3,7") && second.contains("list element"),
            "{error}"
        );
        assert_eq!(save.pending_writes(), 2);
        assert_eq!(save.load_entities(1, 7), invalid);
        save.save_entities(vec![((5, 7), version(15))]).unwrap();
        assert!(save.writes_finished().unwrap());
        let durable = save.ensure_durable().unwrap_err().to_string();
        assert!(
            durable.contains(first) && durable.contains(second),
            "{durable}"
        );
        drop(save);

        let reopened = open();
        for (x, expected) in [(0, 10), (1, 1), (2, 12), (3, 3), (5, 15)] {
            assert_eq!(
                reopened.load_entities(x, 7),
                version(expected),
                "{store:?} x={x}"
            );
        }
        assert!(reopened.load_entities(4, 7).is_empty());
        println!("{store:?}: {error}; reopened versions 10, 1, 12, 3, deleted, 15");
    }
}
