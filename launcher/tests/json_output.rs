//! `--json` prints one JSON document, whatever the command did.
use std::path::Path;
use std::process::Command;

fn json(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_horizon-launcher"))
        .current_dir(root)
        .args(args)
        .arg("--json")
        .env("HORIZON_HOME", root.join("game"))
        .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("HORIZON_LAUNCHER_TRASH", root.join("trash"))
        .env("HORIZON_LAUNCHER_CLIPBOARD", root.join("clipboard"))
        .env("HORIZON_LAUNCHER_DESKTOP", root.join("desktop"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{args:?} printed {text:?}: {e}"))
}

#[test]
fn commands_that_change_something_print_json_too() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let shots = root.join("game/screenshots");
    std::fs::create_dir_all(&shots).unwrap();
    std::fs::write(shots.join("a.png"), "png").unwrap();
    let pack = root.join("Stone.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&pack).unwrap());
    zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(
        &mut zip,
        br#"{"pack":{"pack_format":84,"description":"Stone"}}"#,
    )
    .unwrap();
    zip.start_file(
        "assets/minecraft/lang/en_us.json",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    std::io::Write::write_all(&mut zip, b"{}").unwrap();
    zip.finish().unwrap();

    let added = json(root, &["instance", "import", "Stone.zip"]);
    assert_eq!(
        (&added["file"], &added["enabled"]),
        (&"Stone.zip".into(), &false.into())
    );
    let on = json(root, &["packs", "on", "Stone.zip"]);
    assert_eq!(on["enabled"], true);
    let listed = json(root, &["packs", "list"]);
    assert_eq!(listed[0], on);
    let off = json(root, &["packs", "off", "Stone.zip"]);
    assert_eq!(off["enabled"], false);
    let gone = json(root, &["packs", "remove", "Stone.zip"]);
    assert_eq!(gone["deleted"], "Stone.zip");
    let gone = json(root, &["screenshots", "delete", "a.png"]);
    assert_eq!(gone["deleted"], "a.png");

    let server = json(root, &["multiplayer", "add", "play.example.org"]);
    assert_eq!(server["address"], "play.example.org");
    let again = ["multiplayer", "add", "play.example.org", "--name", "Again"];
    assert_eq!(json(root, &again)["name"], "Again");
    let gone = json(root, &["multiplayer", "remove", "1"]);
    assert_eq!(gone["removed"], server);
    assert_eq!(
        json(root, &["modpack", "list"]),
        serde_json::Value::Array(vec![])
    );
}
