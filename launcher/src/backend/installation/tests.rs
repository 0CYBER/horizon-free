use super::*;

// Stop immediately after the move. As with a killed launcher, the version
// lock is released and no Pending destructor gets to retract the folder.
fn move_download(root: &Path, tag: &str, contents: &str) -> Result<(), String> {
    let staging = staging(root, tag).unwrap();
    let top = staging.path().join("game");
    fs::create_dir(&top).unwrap();
    fs::write(top.join(CLIENT), contents).unwrap();
    let _exclusive = version_lock_in(root, tag, true).unwrap();
    move_pending(&staging, &top, &root.join(tag), tag)?;
    Ok(())
}

#[test]
fn a_picker_retry_recovers_an_interrupted_download_and_leaves_a_live_owner_alone() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("v1");
    move_download(root, "v1", "first").unwrap();
    let handoff = fs::File::open(dir.join(PICKER_PENDING)).unwrap();
    handoff.lock().unwrap();
    assert!(move_download(root, "v1", "competing").is_err());
    assert_eq!(fs::read(dir.join(CLIENT)).unwrap(), b"first");
    // A parallel test can fork between lock and close and inherit the lock until exec.
    handoff.unlock().unwrap();
    drop(handoff);

    move_download(root, "v1", "retry").unwrap();
    assert_eq!(fs::read(dir.join(CLIENT)).unwrap(), b"retry");
    assert!(installed_in(root).is_empty());
}

#[test]
fn a_completion_marker_wins_even_if_the_picker_died_before_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("v1");
    move_download(root, "v1", "installed").unwrap();
    fs::write(dir.join(COMPLETE), "").unwrap();
    assert!(move_download(root, "v1", "replacement").is_err());
    assert_eq!(fs::read(dir.join(CLIENT)).unwrap(), b"installed");
    assert_eq!(installed_in(root), ["v1"]);
}

#[test]
fn a_picker_retry_preserves_unrelated_folders_and_copied_ownership_records() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("v1");
    let other = root.join("v2");
    move_download(root, "v1", "original").unwrap();
    crate::native_mods::tests::move_fresh_folder(&dir, &other);
    // The same directory now has a different version name.
    assert!(move_download(root, "v2", "replacement").is_err());
    assert_eq!(fs::read(other.join(CLIENT)).unwrap(), b"original");

    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("notes"), "keep").unwrap();
    assert!(move_download(root, "v1", "replacement").is_err());
    // The record names v1, but the new directory has never been ours.
    fs::copy(other.join(PICKER_PENDING), dir.join(PICKER_PENDING)).unwrap();
    assert!(move_download(root, "v1", "replacement").is_err());
    assert_eq!(fs::read(dir.join("notes")).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn a_picker_retry_preserves_linked_directories_and_dangling_completion_markers() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("v1");
    let moved = root.join("moved");
    move_download(root, "v1", "original").unwrap();
    fs::rename(&dir, &moved).unwrap();
    symlink(&moved, &dir).unwrap();
    assert!(move_download(root, "v1", "replacement").is_err());
    assert_eq!(fs::read_link(&dir).unwrap(), moved);

    fs::remove_file(&dir).unwrap();
    fs::rename(&moved, &dir).unwrap();
    symlink("missing", dir.join(COMPLETE)).unwrap();
    assert!(move_download(root, "v1", "replacement").is_err());
    assert!(dir.join(COMPLETE).is_symlink());
    assert_eq!(fs::read(dir.join(CLIENT)).unwrap(), b"original");
}
