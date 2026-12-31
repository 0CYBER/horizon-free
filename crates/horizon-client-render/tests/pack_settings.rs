//! A fresh process gives this player a private settings directory and a cold choices cache.
use horizon_client_render::{logging, packs};
use std::fs;

#[test]
fn the_first_pack_load_applies_saved_settings_before_selecting_overlays() {
    let root = tempfile::tempdir().unwrap();
    let player = root.path().join("player");
    logging::set_player_dir(player.clone());
    fs::write(player.join("polytone-configs.json"), r#"{"p:era":"late"}"#).unwrap();

    let packs = root.path().join("resourcepacks");
    let pack = packs.join("P");
    let entries = pack.join("assets/p/polytone/config_entries");
    fs::create_dir_all(&entries).unwrap();
    fs::write(
        entries.join("era.json"),
        r#"{"default_value":"early","allowed_values":["early","late"]}"#,
    )
    .unwrap();
    fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"P","pack_format":104},"overlays":{"entries":[
            {"directory":"late","formats":[0,0],"polytone_condition":"config('p:era') == 'late'"}
        ]}}"#,
    )
    .unwrap();

    let discover = || packs::discover(root.path(), &packs);
    let found = discover();
    assert_eq!(found[0].overlays, ["late"]);
    // A reset in the running game must take precedence over the startup file.
    packs::set_polytone_choices(Default::default());
    assert!(discover()[0].overlays.is_empty());
}
