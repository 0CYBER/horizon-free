//! `Projectile.mayInteract` for a player's projectile is the player's own
//! `ServerPlayer.mayInteract`, world border included: outside it a player's
//! flaming arrow lights no TNT (`TntBlock.onProjectileHit`) and their shot
//! breaks no decorated pot (`DecoratedPotBlock.onProjectileHit`).
use super::*;
use horizon_client::arrows::{ArrowEvent, BlockReaction};

const POS: [i32; 3] = [4, 64, 4];

fn place(game: &mut Game<'_>, name: &str) {
    let state = game.pack.assets.registry.default_state(name).unwrap();
    game.world.set(POS[0], POS[1], POS[2], state).unwrap();
}

fn block(game: &Game<'_>) -> String {
    let state = game.world.block(POS[0], POS[1], POS[2]);
    game.res.facts().get(state).name.to_string()
}

/// What a player's burning arrow that struck the TNT at `POS` asks for.
fn flaming_arrow_hits_tnt(game: &mut Game<'_>) {
    arrow_hits_tnt(game, Some(Who::Player), None);
}

/// The same arrow shot by a guest: during the tick its owner is the guest's
/// entity (`tick_projectiles_now`), and `guest` names the guest.
fn guest_flaming_arrow_hits_tnt(game: &mut Game<'_>) {
    arrow_hits_tnt(game, Some(Who::Mob(5)), Some(1));
}

fn arrow_hits_tnt(game: &mut Game<'_>, owner: Option<Who>, guest: Option<u32>) {
    game.arrow_event(
        Vec3::new(4.5, 65.0, 4.5),
        ArrowEvent::Block {
            pos: BlockPos::new(POS[0], POS[1], POS[2]),
            reaction: BlockReaction::PrimeTnt,
            owner,
            guest,
        },
    );
}

/// A player's snowball striking the block at `POS`.
fn snowball_hits(game: &mut Game<'_>) {
    let mut snowball = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, Some(Who::Player));
    snowball.id = 77;
    game.projectile_breaks_block(&snowball, POS);
}

#[test]
#[ignore = "daily"]
fn outside_the_world_border_a_players_projectile_lights_no_tnt_and_breaks_no_pot() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    // `/worldborder center 1000 1000` and `/worldborder set 100`.
    game.border.set_center([1000.0, 1000.0]);
    game.border.set_size(100.0);
    place(&mut game, "minecraft:tnt");
    flaming_arrow_hits_tnt(&mut game);
    assert_eq!(block(&game), "minecraft:tnt", "the TNT is not lit");
    guest_flaming_arrow_hits_tnt(&mut game);
    assert_eq!(block(&game), "minecraft:tnt", "nor by a guest's arrow");
    place(&mut game, "minecraft:decorated_pot");
    snowball_hits(&mut game);
    assert_eq!(block(&game), "minecraft:decorated_pot", "the pot stays");

    // Inside the border the same hits go through.
    game.border.set_center([0.0, 0.0]);
    snowball_hits(&mut game);
    assert_eq!(block(&game), "minecraft:air", "the pot breaks");
    place(&mut game, "minecraft:tnt");
    flaming_arrow_hits_tnt(&mut game);
    assert_eq!(block(&game), "minecraft:air", "the TNT is lit");
}
