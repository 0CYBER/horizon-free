use super::super::missing_biome_regions::tests::record;
use super::super::tests::Fixture;
use super::*;

fn adopt_offered(f: &Fixture) -> bool {
    f.title
        .buttons(480.0, 262.0)
        .iter()
        .any(|b| b.label == lang::get("horizon.biome_regions.adopt.button"))
}

#[test]
fn edit_world_offers_the_installed_regions_only_when_they_differ() {
    let mut f = Fixture::new();
    f.world("Plain", "Plain");
    f.world("Moor", "Moor");
    // A world without a record, and no region mod installed: nothing to adopt.
    let plain = list_worlds(&f.title.saves)
        .into_iter()
        .find(|w| w.folder == "Plain")
        .unwrap();
    f.title.edit_world("Plain".into(), plain);
    assert!(!adopt_offered(&f));
    // Its saved region's mod is not installed, so adopting would drop the region.
    let file = record(&f, "Moor", false);
    let moor = list_worlds(&f.title.saves)
        .into_iter()
        .find(|w| w.folder == "Moor")
        .unwrap();
    f.title.edit_world("Renamed".into(), moor.clone());
    assert!(adopt_offered(&f));
    // Cancel goes back to Edit World with the typed name; the record is as it was.
    let before = std::fs::read(&file).unwrap();
    f.click(&lang::get("horizon.biome_regions.adopt.button"));
    assert!(matches!(f.title.mode, Mode::AdoptBiomeRegions { .. }));
    f.click(&lang::get_or("gui.cancel", "Cancel"));
    assert!(matches!(&f.title.mode, Mode::Edit { name, .. } if name == "Renamed"));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // Adopting writes the choice into the world, and the opt-in is no longer offered.
    f.click(&lang::get("horizon.biome_regions.adopt.button"));
    f.click(&lang::get("horizon.biome_regions.adopt.confirm"));
    assert!(matches!(
        &f.title.mode,
        Mode::Edit { name, adopt_regions: false, .. } if name == "Renamed"
    ));
    assert!(!adopt_offered(&f));
    assert_ne!(std::fs::read(&file).unwrap(), before);
    // The dropped region no longer asks before the world opens.
    assert_eq!(
        f.title.play(moor),
        Action::Play {
            folder: "Moor".into()
        }
    );
}

#[test]
fn escape_cancels_adoption_and_preserves_the_typed_name_and_record() {
    let mut f = Fixture::new();
    f.world("Moor", "Moor");
    let file = record(&f, "Moor", false);
    let before = std::fs::read(&file).unwrap();
    let world = super::super::tests::only_world(&f);
    f.title.edit_world("Typed name".into(), world);
    f.click(&lang::get("horizon.biome_regions.adopt.button"));
    f.title.escape();
    assert!(matches!(&f.title.mode, Mode::Edit { name, .. } if name == "Typed name"));
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn a_failed_adoption_write_keeps_the_record_and_world_closed_until_retry() {
    let mut f = Fixture::new();
    f.world("Moor", "Moor");
    let file = record(&f, "Moor", false);
    let before = std::fs::read(&file).unwrap();
    let world = super::super::tests::only_world(&f);
    assert_eq!(f.title.play(world.clone()), Action::None);
    f.title.edit_world("Typed name".into(), world.clone());
    f.click(&lang::get("horizon.biome_regions.adopt.button"));
    // A directory at the temporary output path forces a real write failure on every OS.
    let temporary = file.with_file_name("biome_regions.dat_new");
    std::fs::create_dir(&temporary).unwrap();
    assert_eq!(
        f.click(&lang::get("horizon.biome_regions.adopt.confirm")),
        Action::None
    );
    assert!(
        matches!(&f.title.mode, Mode::Error { message, return_to, .. }
        if message.starts_with(lang::get("horizon.biome_regions.save_failed").split("%s").next().unwrap_or_default())
            && matches!(&**return_to, Mode::AdoptBiomeRegions { .. }))
    );
    assert_eq!(std::fs::read(&file).unwrap(), before);
    f.title.escape();
    assert!(matches!(f.title.mode, Mode::AdoptBiomeRegions { .. }));
    std::fs::remove_dir(&temporary).unwrap();
    assert_eq!(
        f.click(&lang::get("horizon.biome_regions.adopt.confirm")),
        Action::None
    );
    assert!(matches!(&f.title.mode, Mode::Edit { name, .. } if name == "Typed name"));
    assert_ne!(std::fs::read(&file).unwrap(), before);
    assert_eq!(
        f.title.play(world),
        Action::Play {
            folder: "Moor".into()
        }
    );
}

#[test]
fn confirm_refuses_a_record_changed_since_the_prompt_was_drawn() {
    let mut f = Fixture::new();
    f.world("Moor", "Moor");
    let file = record(&f, "Moor", false);
    let world = super::super::tests::only_world(&f);
    f.title.edit_world("Typed name".into(), world);
    f.click(&lang::get("horizon.biome_regions.adopt.button"));
    std::fs::write(&file, b"changed since drawing").unwrap();
    assert_eq!(
        f.click(&lang::get("horizon.biome_regions.adopt.confirm")),
        Action::None
    );
    assert!(matches!(&f.title.mode, Mode::Error { return_to, .. }
        if matches!(&**return_to, Mode::AdoptBiomeRegions { .. })));
    assert_eq!(std::fs::read(&file).unwrap(), b"changed since drawing");
}

#[test]
fn conversion_journal_refuses_biome_region_adoption() {
    let mut f = Fixture::new();
    f.world("Moor", "Moor");
    let file = record(&f, "Moor", false);
    let before = std::fs::read(&file).unwrap();
    let world_dir = f.title.saves.join("Moor");
    std::fs::write(world_dir.join(crate::save::CONVERT_JOURNAL), b"native\n").unwrap();
    let world = super::super::tests::only_world(&f);
    f.title.edit_world("Typed name".into(), world);
    f.click(&lang::get("horizon.biome_regions.adopt.button"));
    assert_eq!(
        f.click(&lang::get("horizon.biome_regions.adopt.confirm")),
        Action::None
    );
    assert!(
        matches!(&f.title.mode, Mode::Error { message, return_to, .. }
        if message.starts_with(
            lang::get("horizon.biome_regions.save_failed")
                .split("%s")
                .next()
                .unwrap_or_default()
        ) && (!lang::has("horizon.biome_regions.save_failed")
            || message.contains("re-run the conversion"))
            && matches!(&**return_to, Mode::AdoptBiomeRegions { .. }))
    );
    let err = crate::save::biome_regions::choose(&world_dir, false, true)
        .unwrap_err()
        .to_string();
    assert!(err.contains("re-run the conversion"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

/// `WorldListEntry.editWorld`: a world holding a symbolic link shows the symlink warning over the list.
#[cfg(unix)]
#[test]
fn a_world_holding_a_symbolic_link_is_not_edited() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    f.title.select_world_at(240.0, 60.0, (480.0, 262.0));
    let link = f.title.saves.join("World/link");
    std::os::unix::fs::symlink(&f.title.saves, link).unwrap();
    f.click(&lang::get_or("selectWorld.edit", "Edit"));
    assert!(matches!(
        &f.title.mode,
        Mode::Error { alert: Some(Alert::Symlink), return_to, .. }
            if matches!(**return_to, Mode::Select { .. })
    ));
    assert!(f.title.pending_toast.is_none());
}

/// `WorldListEntry.editWorld` and `EditWorldScreen.onRename`: a world another instance opened
/// meanwhile shows the access toast on the list, before its screen opens or once it is renamed.
#[test]
fn a_world_opened_elsewhere_is_neither_edited_nor_renamed() {
    let mut f = Fixture::new();
    f.world("World", "World");
    f.title.enter_singleplayer();
    let refused = |f: &mut Fixture| {
        assert!(matches!(f.title.mode, Mode::Select { .. }));
        assert!(matches!(
            f.title.pending_toast.take(),
            Some(WorldToast::AccessFailure(folder)) if folder == "World"
        ));
    };
    let edit = lang::get_or("selectWorld.edit", "Edit");
    let lock = |f: &Fixture| crate::save::SessionLock::acquire(&f.title.saves.join("World"));

    f.title.select_world_at(240.0, 60.0, (480.0, 262.0));
    let open = lock(&f).unwrap();
    f.click(&edit);
    refused(&mut f);
    drop(open);

    // The refreshed list greys Edit out until it is read again.
    f.title.enter_singleplayer();
    f.title.select_world_at(240.0, 60.0, (480.0, 262.0));
    f.click(&edit);
    assert!(matches!(f.title.mode, Mode::Edit { .. }));
    let _open = lock(&f).unwrap();
    f.title.confirm_edit();
    refused(&mut f);
}
