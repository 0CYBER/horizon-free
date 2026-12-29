use super::*;
use std::io::Write;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-packs-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn zip_file(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

const META: &[u8] = "{\"pack\":{\"pack_format\":69,\"description\":[\"\",{\"text\":\"Smooth \u{a7}aglass\"},\"\\nand more\"]}}"
    .as_bytes();

const SHADER_META: &str = "schema = 1\nid = \"warm\"\nname = \"Warm Light\"\nversion = \"1.0\"\napi = \"0.2\"\n[[post]]\nfile = \"post.wgsl\"\n";

/// A game folder with three resource packs (one on), and shader packs of both kinds.
fn home(name: &str) -> PathBuf {
    let home = scratch(name);
    let rp = home.join("resourcepacks");
    let picture = crate::test_support::png(64, 64);
    zip_file(
        &rp.join("Glass.zip"),
        &[("pack.mcmeta", META), ("pack.png", &picture)],
    );
    zip_file(&rp.join("Broken.zip"), &[("readme.txt", b"no meta")]);
    fs::create_dir_all(rp.join("Folder Pack")).unwrap();
    fs::write(
        rp.join("Folder Pack/pack.mcmeta"),
        br#"{"pack":{"description":"Mine"}}"#,
    )
    .unwrap();
    zip_file(&rp.join("Zed.zip"), &[("pack.mcmeta", META)]);
    let sp = home.join("shaderpacks");
    fs::create_dir_all(sp.join("warm")).unwrap();
    fs::write(sp.join("warm/horizon-shaders.toml"), SHADER_META).unwrap();
    zip_file(&sp.join("Classic.zip"), &[("shaders/final.fsh", b"")]);
    fs::write(sp.join("notes.txt"), b"").unwrap();
    fs::write(
        home.join("options.txt"),
        "version:4786\nresourcePacks:[\"vanilla\",\"file/Zed.zip\"]\nincompatibleResourcePacks:[\"file/Zed.zip\"]\nlang:fr_ch\n",
    )
    .unwrap();
    fs::write(
        home.join("horizon-graphics.txt"),
        "preset:custom\npickedShaderPack:\nfxaa:true\n",
    )
    .unwrap();
    home
}

/// A toggle rewrites the whole settings file beside it and renames it into
/// place: the other lines stay, and no temporary file is left behind.
#[test]
fn a_toggle_rewrites_options_without_leaving_a_temp_file() {
    let home = home("atomic-toggle");
    let glass = find(&home, Kind::Resource, "Glass.zip").unwrap();
    set_enabled(&home, &glass, true).unwrap();
    let text = fs::read_to_string(home.join("options.txt")).unwrap();
    assert!(text.contains("lang:fr_ch\n"), "other lines stay: {text}");
    assert!(text.contains("file/Glass.zip"), "{text}");
    let names: Vec<String> = fs::read_dir(&home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().all(|name| !name.contains(".tmp")),
        "no temp file left: {names:?}"
    );
    fs::remove_dir_all(&home).unwrap();
}

/// A settings file that is a link to shared settings stays a link, and the
/// shared file is the one rewritten.
#[cfg(unix)]
#[test]
fn a_linked_options_file_stays_linked_and_updates_its_target() {
    let home = home("linked-options");
    let shared = home.join("shared/options.txt");
    fs::create_dir_all(shared.parent().unwrap()).unwrap();
    fs::write(
        &shared,
        "version:4786\nresourcePacks:[\"vanilla\"]\nlang:fr_ch\n",
    )
    .unwrap();
    let link = home.join("options.txt");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&shared, &link).unwrap();
    let glass = find(&home, Kind::Resource, "Glass.zip").unwrap();
    set_enabled(&home, &glass, true).unwrap();
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link itself is kept"
    );
    let text = fs::read_to_string(&shared).unwrap();
    assert!(
        text.contains("file/Glass.zip"),
        "the target changed: {text}"
    );
    assert!(text.contains("lang:fr_ch"), "other lines stay: {text}");
    fs::remove_dir_all(&home).unwrap();
}

/// A link chain past the resolution limit is refused, not renamed over: the
/// shared target and every link in the chain stay as they were.
#[cfg(unix)]
#[test]
fn a_link_chain_past_the_limit_is_refused() {
    let home = home("linked-options-long-chain");
    let shared = home.join("shared/options.txt");
    fs::create_dir_all(shared.parent().unwrap()).unwrap();
    fs::write(&shared, "resourcePacks:[\"vanilla\"]\n").unwrap();
    let mut previous = shared.clone();
    for n in 0..17 {
        let link = home.join(format!("link{n}"));
        std::os::unix::fs::symlink(&previous, &link).unwrap();
        previous = link;
    }
    let options = home.join(OPTIONS);
    fs::remove_file(&options).unwrap();
    std::os::unix::fs::symlink(&previous, &options).unwrap();
    assert!(set_line(&options, "resourcePacks", "[]").is_err());
    assert_eq!(
        fs::read_to_string(&shared).unwrap(),
        "resourcePacks:[\"vanilla\"]\n",
        "the shared target is untouched"
    );
    assert!(
        fs::symlink_metadata(&options)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link itself is kept"
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn lists_what_the_game_reads_and_which_are_on() {
    let home = home("list");
    let rp = list(&home, Kind::Resource);
    let names: Vec<(&str, bool)> = rp.iter().map(|p| (p.file.as_str(), p.enabled)).collect();
    assert_eq!(
        names,
        [
            ("Folder Pack", false),
            ("Glass.zip", false),
            ("Zed.zip", true)
        ],
        "by name; the pack without pack.mcmeta is left out, as the game does"
    );
    let glass = &rp[1];
    assert_eq!(glass.description, "Smooth glass and more");
    let icon = glass.icon.as_deref().unwrap();
    assert_eq!(crate::test_support::dimensions(icon), (64, 64));
    let sp = list(&home, Kind::Shader);
    let names: Vec<&str> = sp.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(names, ["Classic.zip", "Warm Light"]);
    assert!(list(&home.join("none"), Kind::Shader).is_empty());
    fs::remove_dir_all(&home).unwrap();
}

/// Title order is by whole-string lowercase, as before final-sigma handling: `ΟΣ` lowers to
/// `ος` (a prefix of `Οςα`'s `οςα`), so it sorts first; lowercasing character by character
/// would give `οσ` and flip them.
#[test]
fn title_order_keeps_whole_string_lowercase_for_final_sigma() {
    let home = scratch("final-sigma");
    let rp = home.join("resourcepacks");
    for name in ["ΟΣ", "Οςα"] {
        let pack = rp.join(name);
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("pack.mcmeta"),
            br#"{"pack":{"description":"Mine"}}"#,
        )
        .unwrap();
    }
    let packs = list(&home, Kind::Resource);
    let files: Vec<&str> = packs.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(files, ["ΟΣ", "Οςα"]);
    fs::remove_dir_all(&home).unwrap();
}

/// A pack's picture reaches the list made small, and one wider than any GPU's texture limit
/// (20000 × 1, under a kilobyte) not at all: GPUI's atlas added a max-size texture for it on
/// every frame.
#[test]
fn a_pack_picture_reaches_the_list_small_or_not_at_all() {
    let home = scratch("pictures");
    let rp = home.join("resourcepacks");
    for (name, picture) in [("x", (20000, 1)), ("y", (1024, 1024))] {
        let pack = rp.join(name);
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("pack.mcmeta"), META).unwrap();
        let (w, h) = picture;
        fs::write(pack.join("pack.png"), crate::test_support::png(w, h)).unwrap();
    }
    let packs = list(&home, Kind::Resource);
    assert_eq!(packs[0].file, "x");
    assert_eq!(packs[0].icon, None);
    let icon = packs[1].icon.as_deref().unwrap();
    assert_eq!(crate::test_support::dimensions(icon), (128, 128));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn turning_packs_on_and_off_writes_the_games_own_lines() {
    let home = home("toggle");
    let glass = find(&home, Kind::Resource, "Glass.zip").unwrap();
    set_enabled(&home, &glass, true).unwrap();
    let folder = find(&home, Kind::Resource, "folder pack").unwrap();
    set_enabled(&home, &folder, true).unwrap();
    assert!(
        fs::read_to_string(home.join("options.txt")).unwrap().contains(
            "resourcePacks:[\"vanilla\",\"file/Zed.zip\",\"file/Glass.zip\",\"file/Folder Pack\"]\n"
        ),
        "the newest on top"
    );
    let zed = find(&home, Kind::Resource, "Zed.zip").unwrap();
    set_enabled(&home, &zed, false).unwrap();
    assert_eq!(
        fs::read_to_string(home.join("options.txt")).unwrap(),
        "version:4786\nresourcePacks:[\"vanilla\",\"file/Glass.zip\",\"file/Folder Pack\"]\nincompatibleResourcePacks:[]\nlang:fr_ch\n"
    );

    let warm = find(&home, Kind::Shader, "Warm Light").unwrap();
    set_enabled(&home, &warm, true).unwrap();
    let stale_warm = find(&home, Kind::Shader, "Warm Light").unwrap();
    assert!(stale_warm.enabled);
    let classic = find(&home, Kind::Shader, "Classic.zip").unwrap();
    set_enabled(&home, &classic, true).unwrap();
    let stale_classic = find(&home, Kind::Shader, "Classic.zip").unwrap();
    assert!(stale_classic.enabled);
    assert_eq!(
        fs::read_to_string(home.join("horizon-graphics.txt")).unwrap(),
        "preset:custom\npickedShaderPack:Classic.zip\nfxaa:true\n",
        "one shader pack at a time"
    );
    let graphics = home.join(GRAPHICS);
    let classic_selection = fs::read(&graphics).unwrap();
    let warm_legacy = home.join("shaderpacks/warm.txt");
    let warm_options = home.join("shaderpacks/.horizon-options/warm.txt");
    fs::write(&warm_legacy, "strength=1.5\n").unwrap();
    // Both an up-to-date CLI lookup and a stale UI row must leave Classic on.
    let inactive_warm = find(&home, Kind::Shader, "Warm Light").unwrap();
    assert!(!inactive_warm.enabled);
    for inactive in [&inactive_warm, &stale_warm] {
        set_enabled(&home, inactive, false).unwrap();
        assert_eq!(fs::read(&graphics).unwrap(), classic_selection);
        assert!(!warm_options.exists());
        assert_eq!(fs::read_to_string(&warm_legacy).unwrap(), "strength=1.5\n");
    }
    set_enabled(
        &home,
        &find(&home, Kind::Shader, "Classic.zip").unwrap(),
        false,
    )
    .unwrap();
    assert!(list(&home, Kind::Shader).iter().all(|p| !p.enabled));

    set_enabled(&home, &warm, true).unwrap();
    assert_eq!(fs::read_to_string(&warm_options).unwrap(), "strength=1.5\n");
    let native_selection = fs::read(&graphics).unwrap();
    let inactive_classic = find(&home, Kind::Shader, "Classic.zip").unwrap();
    assert!(!inactive_classic.enabled);
    for inactive in [&inactive_classic, &stale_classic] {
        set_enabled(&home, inactive, false).unwrap();
        assert_eq!(fs::read(&graphics).unwrap(), native_selection);
    }
    assert!(find(&home, Kind::Shader, "Warm Light").unwrap().enabled);
    // A cached off row may now name the active pack; the current selection wins.
    set_enabled(&home, &inactive_warm, false).unwrap();
    assert!(list(&home, Kind::Shader).iter().all(|p| !p.enabled));

    // A fresh instance has neither file yet.
    let fresh = scratch("fresh");
    fs::create_dir_all(fresh.join("resourcepacks")).unwrap();
    fs::copy(
        home.join("resourcepacks/Zed.zip"),
        fresh.join("resourcepacks/Zed.zip"),
    )
    .unwrap();
    set_enabled(
        &fresh,
        &find(&fresh, Kind::Resource, "Zed.zip").unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(fresh.join("options.txt")).unwrap(),
        "resourcePacks:[\"vanilla\",\"file/Zed.zip\"]\n"
    );
    fs::remove_dir_all(&home).unwrap();
    fs::remove_dir_all(&fresh).unwrap();
}

#[test]
fn a_dropped_file_goes_to_its_folder_under_a_free_name() {
    let home = home("add");
    let drops = scratch("drops");
    zip_file(&drops.join("Zed.zip"), &[("pack.mcmeta", META)]);
    zip_file(&drops.join("Shiny.zip"), &[("shaders/composite.fsh", b"")]);
    zip_file(
        &drops.join("glow.hshader"),
        &[
            (SHADER_MANIFEST, SHADER_META.as_bytes()),
            ("post.wgsl", b""),
        ],
    );
    fs::write(drops.join("broken.hshader"), b"PK").unwrap();
    zip_file(&drops.join("random.zip"), &[("a.txt", b"")]);
    fs::write(drops.join("picture.png"), b"").unwrap();

    let added = add(&home, &drops.join("Zed.zip")).unwrap();
    assert_eq!(
        (added.kind, added.file.as_str(), added.enabled),
        (Kind::Resource, "Zed (2).zip", false)
    );
    assert_eq!(
        add(&home, &drops.join("Shiny.zip")).unwrap().kind,
        Kind::Shader
    );
    assert!(home.join("shaderpacks/Shiny.zip").is_file());
    assert_eq!(kind_of(&drops.join("glow.hshader")).unwrap(), Kind::Shader);
    assert!(add(&home, &drops.join("broken.hshader")).is_err());
    assert!(add(&home, &drops.join("random.zip")).is_err());
    assert!(add(&home, &drops.join("picture.png")).is_err());
    fs::remove_dir_all(&home).unwrap();
    fs::remove_dir_all(&drops).unwrap();
}

#[test]
fn a_failed_pack_add_leaves_no_copy_or_taken_name() {
    let home = scratch("add-rollback");
    let drops = home.join("drops");
    let dir = home.join("resourcepacks");
    let kept = dir.join("Taken.zip");
    let malformed = dir.join("Taken (2).zip");
    let folder = dir.join("Taken (3).zip");
    zip_file(&kept, &[("pack.mcmeta", META)]);
    zip_file(&malformed, &[("pack.mcmeta", b"not JSON")]);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("pack.mcmeta"), META).unwrap();
    let kept_bytes = fs::read(&kept).unwrap();
    let malformed_bytes = fs::read(&malformed).unwrap();

    for (name, free) in [("Cloud.zip", "Cloud.zip"), ("Taken.zip", "Taken (4).zip")] {
        let source = drops.join(name);
        zip_file(&source, &[("pack.mcmeta", b"not JSON")]);
        let bad_bytes = fs::read(&source).unwrap();
        assert_eq!(kind_of(&source).unwrap(), Kind::Resource);
        let permissions = fs::metadata(&source).unwrap().permissions();
        let mut read_only = permissions.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&source, read_only.clone()).unwrap();
        let rejected = add(&home, &source);
        assert!(fs::metadata(&source).unwrap().permissions().readonly());
        fs::set_permissions(&source, permissions.clone()).unwrap();
        assert!(rejected.is_err());
        assert!(!dir.join(free).exists(), "the failed copy stays: {free}");
        assert_eq!(fs::read(&source).unwrap(), bad_bytes);

        zip_file(&source, &[("pack.mcmeta", META)]);
        let good_bytes = fs::read(&source).unwrap();
        fs::set_permissions(&source, read_only).unwrap();
        let added = add(&home, &source);
        assert!(fs::metadata(&source).unwrap().permissions().readonly());
        fs::set_permissions(&source, permissions.clone()).unwrap();
        let pack = added.unwrap();
        assert!(fs::metadata(&pack.path).unwrap().permissions().readonly());
        fs::set_permissions(&pack.path, permissions).unwrap();
        assert_eq!(
            (pack.kind, pack.file.as_str(), pack.enabled),
            (Kind::Resource, free, false)
        );
        assert_eq!(fs::read(&pack.path).unwrap(), good_bytes);
        assert_eq!(fs::read(&source).unwrap(), good_bytes);
    }
    assert_eq!(fs::read(&kept).unwrap(), kept_bytes);
    assert_eq!(fs::read(&malformed).unwrap(), malformed_bytes);
    assert_eq!(fs::read(folder.join("pack.mcmeta")).unwrap(), META);
    fs::remove_dir_all(&home).unwrap();
}

#[cfg(unix)]
#[test]
fn a_failed_pack_add_leaves_a_dangling_link_untouched() {
    let home = scratch("add-rollback-link");
    let dir = home.join("resourcepacks");
    fs::create_dir_all(&dir).unwrap();
    let missing = home.join("missing");
    let link = dir.join("Cloud.zip");
    std::os::unix::fs::symlink(&missing, &link).unwrap();
    let source = home.join("drops/Cloud.zip");
    zip_file(&source, &[("pack.mcmeta", b"not JSON")]);
    let bad_bytes = fs::read(&source).unwrap();
    assert!(add(&home, &source).is_err());
    assert_eq!(fs::read_link(&link).unwrap(), missing);
    assert!(!missing.exists());
    assert!(!dir.join("Cloud (2).zip").exists());
    assert_eq!(fs::read(&source).unwrap(), bad_bytes);

    zip_file(&source, &[("pack.mcmeta", META)]);
    let good_bytes = fs::read(&source).unwrap();
    let pack = add(&home, &source).unwrap();
    assert_eq!(pack.file, "Cloud (2).zip");
    assert_eq!(fs::read(&pack.path).unwrap(), good_bytes);
    assert_eq!(fs::read(&source).unwrap(), good_bytes);
    assert_eq!(fs::read_link(&link).unwrap(), missing);
    assert!(!missing.exists());
    fs::remove_dir_all(&home).unwrap();
}

#[cfg(unix)]
#[test]
fn a_pack_add_preserves_permissions_under_a_restrictive_umask() {
    use std::os::unix::fs::PermissionsExt;
    const CHILD: &str = "HORIZON_TEST_PACK_ADD_UMASK";
    // Run just this test in a child, so the process-wide umask cannot affect other tests.
    if let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) {
        let source = home.join("Cloud.zip");
        let previous = unsafe { libc::umask(0o666) };
        let added = add(&home, &source);
        unsafe { libc::umask(previous) };
        let pack = added.unwrap();
        assert_eq!(pack.file, "Cloud.zip");
        assert_eq!(fs::read(&pack.path).unwrap(), fs::read(&source).unwrap());
        assert_eq!(
            fs::metadata(&pack.path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        return;
    }
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIP a_pack_add_preserves_permissions_under_a_restrictive_umask: root bypasses mode bits");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("Cloud.zip");
    zip_file(&source, &[("pack.mcmeta", META)]);
    fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
    fs::create_dir(home.path().join("resourcepacks")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            "packs::tests::a_pack_add_preserves_permissions_under_a_restrictive_umask",
        ])
        .env(CHILD, home.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn native_shader_choice_follows_the_manifest_after_rename() {
    let home = home("native-identity");
    let pack = find(&home, Kind::Shader, "warm").unwrap();
    set_enabled(&home, &pack, true).unwrap();
    assert_eq!(
        line_value(
            &fs::read_to_string(home.join(GRAPHICS)).unwrap(),
            "pickedShaderPack"
        ),
        Some("horizon:warm".into())
    );
    fs::rename(
        home.join("shaderpacks/warm"),
        home.join("shaderpacks/renamed"),
    )
    .unwrap();
    assert!(find(&home, Kind::Shader, "renamed").unwrap().enabled);
    set_line(&home.join(GRAPHICS), "pickedShaderPack", "warm-1.0.hshader").unwrap();
    assert!(find(&home, Kind::Shader, "renamed").unwrap().enabled);
    fs::create_dir_all(home.join("shaderpacks/a-copy")).unwrap();
    fs::copy(
        home.join("shaderpacks/renamed/horizon-shaders.toml"),
        home.join("shaderpacks/a-copy/horizon-shaders.toml"),
    )
    .unwrap();
    let listed = list(&home, Kind::Shader);
    assert_eq!(
        listed
            .iter()
            .filter(|p| p.description == "Horizon shader pack")
            .count(),
        1
    );
    assert!(listed.iter().any(|p| p.file == "a-copy" && p.enabled));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn toggling_native_shader_preserves_legacy_options_before_renaming() {
    for old in ["warm", "warm-1.0.hshader"] {
        let home = home(&format!("native-options-{old}"));
        let dir = home.join("shaderpacks");
        let legacy = dir.join(format!("{old}.txt"));
        fs::write(&legacy, "strength=1.5\n").unwrap();
        let graphics = home.join(GRAPHICS);
        set_line(&graphics, "pickedShaderPack", old).unwrap();
        let original = fs::read(&graphics).unwrap();
        let canonical = dir.join(".horizon-options/warm.txt");
        let classic = find(&home, Kind::Shader, "Classic.zip").unwrap();
        assert!(!classic.enabled);
        set_enabled(&home, &classic, false).unwrap();
        assert_eq!(fs::read(&graphics).unwrap(), original);
        assert!(
            !canonical.exists(),
            "unrelated off must not migrate settings"
        );
        assert_eq!(fs::read_to_string(&legacy).unwrap(), "strength=1.5\n");

        let pack = find(&home, Kind::Shader, "warm").unwrap();
        assert!(pack.enabled);
        set_enabled(&home, &pack, false).unwrap();
        assert!(list(&home, Kind::Shader).iter().all(|p| !p.enabled));
        assert_eq!(fs::read_to_string(&canonical).unwrap(), "strength=1.5\n");
        fs::rename(dir.join("warm"), dir.join("renamed")).unwrap();
        let renamed = find(&home, Kind::Shader, "renamed").unwrap();
        set_enabled(&home, &renamed, true).unwrap();
        fs::write(&legacy, "strength=2\n").unwrap();
        set_enabled(&home, &renamed, true).unwrap();
        assert_eq!(fs::read_to_string(&canonical).unwrap(), "strength=1.5\n");
        assert_eq!(fs::read_to_string(legacy).unwrap(), "strength=2\n");
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn switching_to_classic_preserves_the_outgoing_native_options_after_update() {
    let home = home("native-switch");
    let dir = home.join("shaderpacks");
    fs::rename(dir.join("warm"), dir.join(".old-fixture")).unwrap();
    zip_file(
        &dir.join("warm-2.0.hshader"),
        &[(SHADER_MANIFEST, SHADER_META.as_bytes())],
    );
    let legacy = dir.join("warm-1.0.hshader.txt");
    fs::write(&legacy, "strength=1.5\n").unwrap();
    set_line(&home.join(GRAPHICS), "pickedShaderPack", "warm-1.0.hshader").unwrap();
    let classic = find(&home, Kind::Shader, "Classic.zip").unwrap();
    set_enabled(&home, &classic, true).unwrap();
    let native = find(&home, Kind::Shader, "warm-2.0.hshader").unwrap();
    set_enabled(&home, &native, true).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join(".horizon-options/warm.txt")).unwrap(),
        "strength=1.5\n"
    );
    assert_eq!(fs::read_to_string(legacy).unwrap(), "strength=1.5\n");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn invalid_native_manifest_does_not_hide_a_valid_duplicate() {
    let home = home("native-invalid-duplicate");
    let dir = home.join("shaderpacks");
    fs::rename(dir.join("warm"), dir.join(".old-fixture")).unwrap();
    let invalid = SHADER_META.replace("schema = 1", "schema = 99");
    zip_file(
        &dir.join("a.hshader"),
        &[(SHADER_MANIFEST, invalid.as_bytes())],
    );
    zip_file(
        &dir.join("z.hshader"),
        &[(SHADER_MANIFEST, SHADER_META.as_bytes())],
    );
    set_line(&home.join(GRAPHICS), "pickedShaderPack", "horizon:warm").unwrap();
    let native = find(&home, Kind::Shader, "z.hshader").unwrap();
    assert!(native.enabled);
    let invalid = find(&home, Kind::Shader, "a.hshader").unwrap();
    assert!(!invalid.enabled);
    set_enabled(&home, &invalid, true).unwrap();
    assert_eq!(
        line_value(
            &fs::read_to_string(home.join(GRAPHICS)).unwrap(),
            "pickedShaderPack"
        ),
        Some("a.hshader".into())
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_options_file_over_the_cap_is_neither_read_nor_rewritten() {
    let home = scratch("huge-options");
    let options = home.join(OPTIONS);
    fs::File::create(&options)
        .unwrap()
        .set_len(crate::instances::MAX_TEXT_FILE + 1)
        .unwrap();
    assert_eq!(read_text(&options), "");
    assert!(set_line(&options, "resourcePacks", "[]").is_err());
    assert_eq!(
        fs::metadata(&options).unwrap().len(),
        crate::instances::MAX_TEXT_FILE + 1
    );
    fs::remove_dir_all(home).unwrap();
}
