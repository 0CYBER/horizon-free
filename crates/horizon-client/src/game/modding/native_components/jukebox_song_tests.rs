use super::*;
use horizon_client::items::{ItemInfo, Items};
use horizon_items::items::Song;
use horizon_protocol::registry::Dynamic;
use std::sync::Arc;

#[test]
fn resolve_jukebox_song_reads_default_override_removal_and_remote_synced_songs() {
    let mut items = Items::for_tests(Default::default());
    Arc::make_mut(&mut items.items).insert(
        "minecraft:music_disc_13".into(),
        ItemInfo {
            id: Arc::from("minecraft:music_disc_13"),
            jukebox_song: Some("minecraft:13".into()),
            ..Default::default()
        },
    );
    Arc::make_mut(&mut items.items).insert(
        "minecraft:stone".into(),
        ItemInfo {
            id: Arc::from("minecraft:stone"),
            ..Default::default()
        },
    );
    items.songs.insert(
        "minecraft:13".into(),
        Song {
            sound: "minecraft:music_disc.13".into(),
            length_ticks: 3560,
            comparator: 1,
            description: serde_json::json!({"translate": "jukebox_song.minecraft.13"}),
        },
    );
    items.songs.insert(
        "minecraft:cat".into(),
        Song {
            sound: "minecraft:music_disc.cat".into(),
            length_ticks: 3700,
            comparator: 2,
            description: serde_json::json!({"translate": "jukebox_song.minecraft.cat"}),
        },
    );
    items.songs.insert(
        "mymod:local_only".into(),
        Song {
            sound: "mymod:music_disc.local".into(),
            length_ticks: 200,
            comparator: 7,
            description: serde_json::json!("Local Tune"),
        },
    );

    // Vanilla disc uses item default.
    let disc = ItemStack::new("minecraft:music_disc_13", 1);
    let info = resolve_jukebox_song(&disc, &items, None).expect("default disc song");
    assert_eq!(info.id, mod_api::Identifier::parse("minecraft:13").unwrap());
    assert_eq!(
        info.sound_event,
        mod_api::Identifier::parse("minecraft:music_disc.13").unwrap()
    );
    assert_eq!(info.length_ticks, 3560);
    assert_eq!(info.comparator_output, 1);
    assert_eq!(
        info.description,
        mod_api::Text::translate("jukebox_song.minecraft.13", Vec::new())
    );

    // Per-stack override to a custom/mod song.
    let mut overridden = disc.clone();
    overridden.data_mut().set_other(
        "minecraft:jukebox_playable",
        Some(Tag::String("mymod:local_only".into())),
    );
    let custom = resolve_jukebox_song(&overridden, &items, None).expect("overridden song");
    assert_eq!(
        custom.id,
        mod_api::Identifier::parse("mymod:local_only").unwrap()
    );
    assert_eq!(custom.length_ticks, 200);
    assert_eq!(custom.comparator_output, 7);
    assert_eq!(custom.description, mod_api::Text::literal("Local Tune"));

    // Unqualified override resolves in the minecraft namespace.
    let mut unqualified = disc.clone();
    unqualified.data_mut().set_other(
        "minecraft:jukebox_playable",
        Some(Tag::String("cat".into())),
    );
    let cat = resolve_jukebox_song(&unqualified, &items, None).expect("unqualified cat");
    assert_eq!(cat.id, mod_api::Identifier::parse("minecraft:cat").unwrap());
    assert_eq!(cat.comparator_output, 2);

    // Removed component returns None.
    let mut removed = disc.clone();
    removed.data_mut().set_other(
        "!minecraft:jukebox_playable",
        Some(Tag::Compound(Default::default())),
    );
    assert_eq!(resolve_jukebox_song(&removed, &items, None), None);

    // Non-disc stack without component returns None.
    let stone = ItemStack::new("minecraft:stone", 1);
    assert_eq!(resolve_jukebox_song(&stone, &items, None), None);

    // Non-string (inline) component returns None.
    let mut inline = disc.clone();
    inline.data_mut().set_other(
        "minecraft:jukebox_playable",
        Some(Tag::compound([(
            "length_in_seconds",
            Tag::Float(10.0_f32.to_bits()),
        )])),
    );
    assert_eq!(resolve_jukebox_song(&inline, &items, None), None);

    // Unknown song id returns None.
    let mut unknown = disc.clone();
    unknown.data_mut().set_other(
        "minecraft:jukebox_playable",
        Some(Tag::String("mymod:missing".into())),
    );
    assert_eq!(resolve_jukebox_song(&unknown, &items, None), None);

    // Remote client: synced custom tag, known-pack fallback (None), and local-only exclusion.
    let mut remote = Dynamic::default();
    let synced_tag = Tag::compound([
        ("sound_event", Tag::String("mypack:music.remote".into())),
        ("length_in_seconds", Tag::Float(12.5_f32.to_bits())),
        ("comparator_output", Tag::Byte(9)),
        (
            "description",
            Tag::compound([(
                "translate",
                Tag::String("jukebox_song.mypack.remote".into()),
            )]),
        ),
    ]);
    remote.registries.insert(
        "minecraft:jukebox_song".into(),
        vec![
            ("minecraft:13".into(), None),
            ("mypack:remote_song".into(), Some(synced_tag)),
        ],
    );

    // Known-pack entry falls back to items.songs.
    let known_pack =
        resolve_jukebox_song(&disc, &items, Some(&remote)).expect("known-pack fallback");
    assert_eq!(known_pack, info);

    // Synced custom entry decodes from the server's NBT tag.
    let mut remote_disc = disc.clone();
    remote_disc.data_mut().set_other(
        "minecraft:jukebox_playable",
        Some(Tag::String("mypack:remote_song".into())),
    );
    let synced =
        resolve_jukebox_song(&remote_disc, &items, Some(&remote)).expect("synced remote song");
    assert_eq!(
        synced.id,
        mod_api::Identifier::parse("mypack:remote_song").unwrap()
    );
    assert_eq!(
        synced.sound_event,
        mod_api::Identifier::parse("mypack:music.remote").unwrap()
    );
    assert_eq!(synced.length_ticks, 250);
    assert_eq!(synced.comparator_output, 9);
    assert_eq!(
        synced.description,
        mod_api::Text::translate("jukebox_song.mypack.remote", Vec::new())
    );

    // Local-only song absent from the server's synced registry returns None.
    assert_eq!(
        resolve_jukebox_song(&overridden, &items, Some(&remote)),
        None
    );
}
