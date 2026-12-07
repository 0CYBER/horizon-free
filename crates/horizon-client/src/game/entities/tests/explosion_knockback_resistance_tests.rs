//! `ServerExplosion.hurtEntities`: a mob's push is scaled by
//! `1 - getAttributeValue(EXPLOSION_KNOCKBACK_RESISTANCE)`, whatever gives it
//! the attribute: `/attribute`, Blast Protection on its armor, or a sulfur
//! cube's body. Wind bursts are explosions too.
use super::*;
use crate::game::commands::Target;
use crate::game::game_tests::tests::server_game;
use crate::game::living_attributes::AttributeWrite;
use crate::game::wind::Source;
use horizon_client::items::ItemStack;
use horizon_client::mobs::{Mob, finalize as f, sulfur_cube};

const CENTER: [f64; 3] = [8.5, 64.0, 8.5];
const RESISTANCE: &str = "minecraft:explosion_knockback_resistance";

/// The only mob: a `kind` at `x` on the blast's row, unhurt by what follows,
/// then readied by `edit`.
fn place(game: &mut Game<'_>, kind: &str, x: f64, edit: impl FnOnce(&mut Game<'_>)) {
    game.mobs.clear();
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mut m = Mob::new(7, kind, Vec3::new(x, 64.0, 8.5), 0.0);
    m.health = 100.0;
    game.mobs.push(m);
    edit(game);
}

/// A TNT-sized blast at `CENTER`; the mob's velocity after it.
fn blasted(game: &mut Game<'_>) -> Vec3 {
    game.server_explode(CENTER, 4.0, BlockInteraction::Keep, false)
        .unwrap();
    game.mobs[0].velocity
}

fn base(value: f64) -> impl FnOnce(&mut Game<'_>) {
    move |game| {
        assert_eq!(
            game.write_attribute(Target::Mob(7), RESISTANCE, AttributeWrite::Base(value)),
            Some(true)
        );
    }
}

fn blast_protected(pieces: &[(usize, &'static str, u32)]) -> impl FnOnce(&mut Game<'_>) {
    let pieces = pieces.to_vec();
    move |game| {
        for (slot, item, level) in pieces {
            let mut stack = ItemStack::new(item, 1);
            stack.set_crafting_enchantments(vec![("minecraft:blast_protection".into(), level)]);
            f::set_item_stack(&mut game.mobs[0], slot, stack);
        }
    }
}

fn assert_scaled(case: &str, push: Vec3, full: Vec3, share: f64) {
    for (got, want) in
        [push.x, push.y, push.z]
            .into_iter()
            .zip([full.x * share, full.y * share, full.z * share])
    {
        assert!(
            (got - want).abs() < 1e-9,
            "{case}: pushed {push:?}, wanted {share} of {full:?}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn a_blast_pushes_a_mob_less_by_its_explosion_knockback_resistance() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let zombie = "minecraft:zombie";
    place(&mut game, zombie, 14.5, |_| {});
    let full = blasted(&mut game);
    assert!(full.x > 0.0, "a bare zombie is pushed away: {full:?}");

    // `/attribute ... explosion_knockback_resistance base set`.
    place(&mut game, zombie, 14.5, base(0.5));
    assert_scaled("base 0.5", blasted(&mut game), full, 0.5);
    place(&mut game, zombie, 14.5, base(1.0));
    assert_scaled("base 1", blasted(&mut game), full, 0.0);

    // Blast Protection: +0.15 a level on each piece, a float
    // (`LevelBasedValue.Linear`: 0.15 + 0.15 per level above the first).
    let one = [(f::CHEST, "minecraft:iron_chestplate", 2)];
    place(&mut game, zombie, 14.5, blast_protected(&one));
    let level_two = 1.0 - f64::from(0.15f32 + 0.15f32);
    assert_scaled("Blast Protection II", blasted(&mut game), full, level_two);
    let two = [
        (f::HEAD, "minecraft:iron_helmet", 4),
        (f::CHEST, "minecraft:iron_chestplate", 4),
    ];
    place(&mut game, zombie, 14.5, blast_protected(&two));
    assert_scaled("two Blast Protection IV", blasted(&mut game), full, 0.0);

    // A chestplate swapped by a setter since the last `collectEquipmentChanges`:
    // the live map's modifier from the old one leaves, only the new one's counts.
    let modded = |id: &str, amount: f64| {
        use horizon_core::nbt::Tag;
        let mut stack = ItemStack::new("minecraft:iron_chestplate", 1);
        let row = Tag::compound([
            ("type", Tag::String(RESISTANCE.into())),
            ("id", Tag::String(id.into())),
            ("amount", Tag::Double(amount.to_bits())),
            ("operation", Tag::String("add_value".into())),
            ("slot", Tag::String("chest".into())),
        ]);
        stack
            .data_mut()
            .set_other("minecraft:attribute_modifiers", Some(Tag::List(vec![row])));
        stack
    };
    place(&mut game, zombie, 14.5, |game| {
        f::set_item_stack(&mut game.mobs[0], f::CHEST, modded("test:old", 0.25));
        // The write collects the gear, as the tick's pass would.
        base(0.0)(game);
        f::set_item_stack(&mut game.mobs[0], f::CHEST, modded("test:new", 0.5));
    });
    assert_scaled("chestplate swapped", blasted(&mut game), full, 0.5);

    // A sulfur cube's high_resistance body (soul sand) adds 0.7, as a float.
    let cube = "minecraft:sulfur_cube";
    let body = |item: Option<&str>| {
        let item = item.map(std::sync::Arc::<str>::from);
        move |game: &mut Game<'_>| {
            let m = &mut game.mobs[0];
            m.extra.set_body(item);
            m.extra.armor_attributes = game.motion.attributes.create(&m.kind.id).map(Box::new);
            sulfur_cube::adopt_body(m);
        }
    };
    place(&mut game, cube, 14.5, body(None));
    let bare = blasted(&mut game);
    assert!(bare.x > 0.0, "a bodiless cube is pushed away: {bare:?}");
    place(&mut game, cube, 14.5, body(Some("minecraft:soul_sand")));
    let resisted = 1.0 - f64::from(0.7f32);
    assert_scaled("soul sand body", blasted(&mut game), bare, resisted);
}

#[test]
#[ignore = "daily"]
fn a_wind_burst_pushes_a_mob_less_by_its_explosion_knockback_resistance() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let zombie = "minecraft:zombie";
    let burst = |game: &mut Game<'_>| {
        game.wind_burst(CENTER, 2.0, 1.0, Source::WIND_BURST)
            .unwrap();
        game.mobs[0].velocity
    };
    place(&mut game, zombie, 10.5, |_| {});
    let full = burst(&mut game);
    assert!(full.x > 0.0, "a bare zombie is blown away: {full:?}");
    place(&mut game, zombie, 10.5, base(0.5));
    assert_scaled("base 0.5", burst(&mut game), full, 0.5);
    let two = [
        (f::LEGS, "minecraft:iron_leggings", 4),
        (f::FEET, "minecraft:iron_boots", 4),
    ];
    place(&mut game, zombie, 10.5, blast_protected(&two));
    assert_scaled("two Blast Protection IV", burst(&mut game), full, 0.0);
}
