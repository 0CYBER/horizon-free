use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{
    advancements::Tree,
    lan::{Out, PlayerSender, ServerAdvancements, data::SyncData},
};
use horizon_protocol::{
    buf::{Codec, Reader},
    ids::play::clientbound as ids,
    packets::play::UpdateAdvancements,
};
use mod_api::{Flow, Hooks, ModEntry, PlayerAdvancementEffectsEvent, ServerHost};
use std::sync::Arc;

struct Challenge;
#[mod_api::__subscriptions]
impl Hooks for Challenge {
    fn player_advancement_effects(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerAdvancementEffectsEvent<'_>,
    ) -> Flow {
        if event.player.uuid() == 12 && event.advancement.to_string() == "challenge:held" {
            return Flow::Cancel;
        }
        Flow::Continue
    }
}

fn with_challenge(files: &[(&str, &str)], test: impl FnOnce(&mut crate::game::Game<'_>, SyncData)) {
    let root = std::env::temp_dir().join(format!(
        "horizon-challenge-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let dir = root.join("data/challenge/advancement");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, definition) in files {
        std::fs::write(dir.join(format!("{name}.json")), definition).unwrap();
    }
    let policy = ModEntry::new("challenge", Box::new(Challenge));
    mod_platform::testing::with_mods(vec![policy].into(), || {
        with_guests(|game| {
            game.adv.tree = Arc::new(Tree::load(&root.join("data")));
            game.adv.loaded = true;
            let mut sync = SyncData::empty();
            sync.advancements = ServerAdvancements::load(
                &root,
                &horizon_world::loot::PackOverlay::NONE,
                std::collections::BTreeMap::from([(
                    "challenge:reward".into(),
                    r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond","count":1}}"#.into(),
                )]),
                Default::default(),
            );
            test(game, sync);
        });
    });
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_held_completion_keeps_progress_and_leaves_other_toasts_and_rewards_alone() {
    let held = r#"{"display":{"icon":{"id":"minecraft:diamond"},"title":"Held","description":"Challenge","background":"minecraft:block/stone"},"criteria":{"done":{"trigger":"minecraft:impossible"}},"rewards":{"experience":30}}"#;
    let open = r#"{"display":{"icon":{"id":"minecraft:stone"},"title":"Open","description":"Challenge","background":"minecraft:block/stone"},"criteria":{"done":{"trigger":"minecraft:impossible"}},"rewards":{"experience":4}}"#;
    with_challenge(&[("held", held), ("open", open)], |game, sync| {
        game.with_advancement_hub(|hub, owners| hub.reload_resources(Arc::new(sync), owners));
        game.run_native_advancement_grants();
        let (tx, rx) = std::sync::mpsc::channel();
        let host = game.lan.as_mut().unwrap();
        host.hub.guests.update_connection(12, |guest| {
            guest.advancements_loaded = true;
            guest.sent_health = Some((20.0, 20, true));
        });
        host.hub.flush_progress(12);
        host.hub.guests.update_connection(12, |guest| {
            guest.sender = PlayerSender::new(tx, Arc::default());
        });
        game.as_guest(12, |game| {
            let held = game.adv.tree.by_id["challenge:held"];
            let open = game.adv.tree.by_id["challenge:open"];
            assert!(game.grant_advancement(held, None));
            assert!(game.adv.announced.is_empty());
            assert!(game.grant_advancement(open, None));
            assert_eq!(game.adv.announced.len(), 1);
        })
        .unwrap();
        let host = game.lan.as_mut().unwrap();
        host.hub.flush_progress(12);
        let guest = host.hub.guest(12).unwrap();
        assert_eq!(guest.xp_total, 4);
        assert!(guest.advancements.has("challenge:held", "done"));
        assert!(guest.advancements.has("challenge:open", "done"));
        let mut shown = Vec::new();
        for out in rx.try_iter() {
            let Out::Packet(body) = out else { continue };
            let mut reader = Reader::new(&body);
            if reader.varint().unwrap() != ids::UPDATE_ADVANCEMENTS {
                continue;
            }
            let update = UpdateAdvancements::read(&mut reader).unwrap();
            for (id, criteria) in update.progress {
                if criteria.iter().any(|(_, when)| when.is_some()) {
                    shown.push((id, update.show && !update.reset));
                }
            }
        }
        shown.sort();
        assert_eq!(
            shown,
            [
                ("challenge:held".into(), false),
                ("challenge:open".into(), true)
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_tick_grant_withholds_the_recipe_only_for_the_selected_player() {
    let held = r#"{"criteria":{"seen":{"trigger":"minecraft:tick"}},"rewards":{"recipes":["challenge:reward"]}}"#;
    with_challenge(&[("held", held)], |game, sync| {
        // An earlier import for the other guest must not invalidate a new
        // completion on reload. Neither guest is taking a turn during this vote.
        let other = game.player(13).unwrap();
        assert!(game.player_set_advancements(other, "{}"));
        let host = game.lan.as_mut().unwrap();
        host.hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        host.hub.mods_loaded = true;
        game.with_advancement_hub(|hub, owners| hub.reload_resources(Arc::new(sync), owners));
        game.run_native_advancement_grants();
        let host = game.lan.as_ref().unwrap();
        for conn in [12, 13] {
            let guest = host.hub.guest(conn).unwrap();
            assert!(guest.advancements.has("challenge:held", "seen"));
            assert_eq!(guest.recipe_book.knows("challenge:reward"), conn == 13);
        }
    });
}
