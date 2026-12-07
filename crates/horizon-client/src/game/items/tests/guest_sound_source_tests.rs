//! The category the other players hear a guest's `Level.playSound(player, …)` in: the one the
//! vanilla caller names, not Players. `BlockTransformer.transformBlock` and
//! `BucketItem.playEmptySound` play on BLOCKS, `MobBucketItem.playEmptySound` on NEUTRAL.
use crate::game::game_tests::tests::server_game;
use crate::game::{Game, GuestUse, Hit};
use horizon_client::first_person::Hand;
use horizon_client::items::ItemStack;
use mod_api::SoundSource;

/// A server's game on a guest's turn, its level sounds captured for the network.
fn guest_game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = server_game(resources);
    game.build_registries();
    game.creative = false;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(2.5, 4.0, 2.5),
        )
        .unwrap(),
    );
    game.lan_acting = Some(1);
    game.audio.capture = Some(Vec::new());
    game
}

/// Puts `name` at `pos`.
fn place(game: &mut Game<'_>, pos: [i32; 3], name: &str) {
    let state = game.pack.assets.registry.default_state(name).unwrap();
    game.world.set(pos[0], pos[1], pos[2], state).unwrap();
}

/// The top face of `pos`.
fn top(pos: [i32; 3]) -> Hit {
    Hit {
        pos,
        face: [0, 1, 0],
        point: [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 0.5,
        ],
        inside: false,
    }
}

/// The acting guest's sounds the others hear: event and category.
fn heard<'g>(game: &'g Game<'_>) -> Vec<(&'g str, SoundSource)> {
    game.guest_level_sounds
        .iter()
        .map(|(event, _, _, _, source)| (event.trim_start_matches("minecraft:"), *source))
        .collect()
}

/// A guest stripping a log: the others hear `item.axe.strip` on Blocks
/// (`BlockTransformer.transformBlock`), not as the guest's own Players sound.
#[test]
#[ignore = "daily"]
fn a_guests_axe_strip_is_heard_on_blocks() {
    let mut resources = None;
    let mut game = guest_game(&mut resources);
    let log = [2, 4, 3];
    place(&mut game, log, "minecraft:oak_log");
    *game.held_mut() = Some(ItemStack::new("minecraft:iron_axe", 1));
    let hit = top(log);
    game.forced_hit = Some(hit);
    game.guest_use = Some(GuestUse::OnBlock(Hand::Main));
    game.with_player_actor(|g| g.use_hand(Some(&hit))).unwrap();
    game.guest_use = None;
    assert_eq!(heard(&game), [("item.axe.strip", SoundSource::Blocks)]);
    assert!(game.guest_player_sounds.is_empty());
}

/// A guest emptying buckets: a water bucket's `item.bucket.empty` on Blocks
/// (`BucketItem.playEmptySound`), a cod bucket's `item.bucket.empty_fish` on
/// Neutral (`MobBucketItem.playEmptySound`).
#[test]
#[ignore = "daily"]
fn a_guests_bucket_empty_sounds_keep_their_vanilla_category() {
    let mut resources = None;
    let mut game = guest_game(&mut resources);
    for (pos, bucket) in [
        ([2, 4, 3], "minecraft:water_bucket"),
        ([6, 4, 3], "minecraft:cod_bucket"),
    ] {
        place(&mut game, pos, "minecraft:stone");
        *game.held_mut() = Some(ItemStack::new(bucket, 1));
        let hit = top(pos);
        game.forced_hit = Some(hit);
        assert!(game.use_hand(Some(&hit)).unwrap(), "{bucket} empties");
    }
    assert_eq!(
        heard(&game),
        [
            ("item.bucket.empty", SoundSource::Blocks),
            ("item.bucket.empty_fish", SoundSource::Neutral),
        ]
    );
    assert!(game.guest_player_sounds.is_empty());
}
