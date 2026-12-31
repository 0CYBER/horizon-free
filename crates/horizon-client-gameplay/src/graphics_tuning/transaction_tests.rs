use super::*;

fn at(render_distance: u32) -> Profile {
    Profile {
        graphics_api: "vulkan".into(),
        render_distance,
    }
}

#[test]
fn undo_stays_consumed_after_restoring_settings_and_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("undo.json");
    let graphics = dir.path().join("graphics.json");
    let mut undo = Some(Undo {
        before: at(8),
        after: at(16),
    });
    write_json(&file, &undo).unwrap();
    fs::create_dir(file.with_extension("new")).unwrap();
    commit_profile(&file, &mut undo, None, || write_json(&graphics, &at(8))).unwrap();
    assert!(undo.is_none());
    let restored = read_json::<Profile>(&graphics).unwrap().unwrap();
    assert_eq!(restored, at(8));
    assert!(read_json::<Option<Undo>>(&file).unwrap().unwrap().is_none());
}

#[test]
fn failed_graphics_restore_keeps_the_undo_available_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("undo.json");
    let mut undo = Some(Undo {
        before: at(8),
        after: at(16),
    });
    write_json(&file, &undo).unwrap();
    assert!(commit_profile(&file, &mut undo, None, || fs::write(dir.path(), "blocked")).is_err());
    assert_eq!(undo.unwrap().after, at(16));
    let saved = read_json::<Undo>(&file).unwrap().unwrap();
    assert_eq!((saved.before, saved.after), (at(8), at(16)));
}

#[test]
fn failed_apply_restores_the_previous_undo_record() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("undo.json");
    let mut undo = Some(Undo {
        before: at(8),
        after: at(16),
    });
    write_json(&file, &undo).unwrap();
    let next = Some(Undo {
        before: at(16),
        after: at(24),
    });
    assert!(commit_profile(&file, &mut undo, next, || fs::write(dir.path(), "blocked")).is_err());
    assert_eq!(undo.unwrap().before, at(8));
    let saved = read_json::<Undo>(&file).unwrap().unwrap();
    assert_eq!((saved.before, saved.after), (at(8), at(16)));
}

#[test]
fn invalid_journals_are_preserved_separately_and_move_errors_surface() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal {
        dir: dir.path().to_owned(),
        path: dir.path().join("session.json"),
        _lock: File::create(dir.path().join("session.lock")).unwrap(),
    };
    fs::write(&journal.path, "first").unwrap();
    let first = journal.preserve_invalid().unwrap();
    fs::write(&journal.path, "second").unwrap();
    let second = journal.preserve_invalid().unwrap();
    assert_eq!(fs::read_to_string(first).unwrap(), "first");
    assert_eq!(fs::read_to_string(second).unwrap(), "second");
    assert_eq!(
        journal.preserve_invalid().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}
