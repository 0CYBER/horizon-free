//! Sounds an entity plays through its own `Entity.playSound` or
//! `LivingEntity.onEquipItem` are on its `getSoundSource()`, not on the slider
//! their `item.*` name would pick (#20971): a bucketed fish, a wolf's armor,
//! sheared and equipped mount gear, a returning trident. Placing an armor stand
//! is `ArmorStandItem.useOn`'s BLOCKS.
use crate::game::{Game, Hit, InteractTarget, Screen};
use horizon_client::{chunk::Chunk, items::ItemStack, mobs::Mob, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use mod_api::SoundSource;
use std::sync::Arc;

const BLOCKS: usize = SoundSource::Blocks as usize;
const NEUTRAL: usize = SoundSource::Neutral as usize;

/// A survival player at (0.5, 64, 0.5) in an empty chunk.
fn fixture(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        playing(game);
        test(game);
    });
}

fn playing(game: &mut Game<'_>) {
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.screen = Screen::Playing;
    game.selected = 0;
    game.set_mode_id(0);
}

fn spawn(game: &mut Game<'_>, kind: &str, id: u32) -> usize {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mut mob = Mob::new(id, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
    mob.no_ai = true;
    game.mobs.push(mob);
    game.mobs.len() - 1
}

fn target(id: u32) -> Option<InteractTarget> {
    Some(InteractTarget {
        id: id as i32,
        location: [0.0, 0.0, 0.0],
    })
}

/// The (source, position) of each captured `event`, and the capture cleared.
fn heard(game: &mut Game<'_>, event: &str) -> Vec<(usize, [f64; 3])> {
    let sounds = game.audio.capture.replace(Vec::new()).unwrap_or_default();
    sounds
        .iter()
        .filter(|s| s.event == event)
        .map(|s| (s.source, s.position))
        .collect()
}

/// `Cat.hiss`: `makeSound`, so the voice's pitch, at the cat's feet, and
/// nothing from a silent one.
#[test]
#[ignore = "daily"]
fn a_cats_hiss_is_heard_at_its_feet_unless_silent() {
    use horizon_core::random::RandomSource;
    fixture(|game| {
        for silent in [false, true] {
            game.mobs.clear();
            let cat = spawn(game, "minecraft:cat", 7);
            game.mobs[cat].silent = silent;
            let mut random = game.mobs[cat].random.clone();
            let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
            game.audio.capture = Some(Vec::new());
            game.handle_mob_events(vec![horizon_client::mobs::MobEvent::Hiss { mob: 7 }])
                .unwrap();
            let sounds = game.audio.capture.take().unwrap();
            let heard: Vec<_> = sounds
                .iter()
                .map(|s| (s.source, s.position, s.volume, s.pitch))
                .collect();
            let expected = [(NEUTRAL, [2.5, 64.0, 2.5], 1.0, pitch)];
            assert_eq!(heard, expected[usize::from(silent)..], "silent: {silent}");
        }
    });
}

/// `Bucketable.bucketMobPickup`: `pickupEntity.playSound(getPickupSound())`,
/// on the fish's NEUTRAL source at its feet, and nothing from a silent one.
#[test]
#[ignore = "daily"]
fn a_bucketed_fish_is_heard_at_its_feet_on_its_own_source() {
    fixture(|game| {
        for silent in [false, true] {
            game.mobs.clear();
            let index = spawn(game, "minecraft:cod", 7);
            game.mobs[index].silent = silent;
            game.inventory[0] = Some(ItemStack::new("minecraft:water_bucket", 1));
            game.audio.capture = Some(Vec::new());
            assert!(game.interact_mob(target(7)).unwrap());
            let expected = if silent {
                vec![]
            } else {
                vec![(NEUTRAL, [2.5, 64.0, 2.5])]
            };
            assert_eq!(
                heard(game, "minecraft:item.bucket.fill_fish"),
                expected,
                "silent: {silent}"
            );
        }
    });
}

/// `Wolf.mobInteract`: the owner's wolf armor goes on through `onEquipItem`,
/// and a scute repairs it with `this.playSound(WOLF_ARMOR_REPAIR)`: both on
/// the wolf's NEUTRAL source.
#[test]
#[ignore = "daily"]
fn wolf_armor_put_on_and_repaired_is_heard_on_the_wolfs_source() {
    fixture(|game| {
        let index = spawn(game, "minecraft:wolf", 7);
        let owner = game.acting_player_uuid();
        game.mobs[index].extra.tame = true;
        game.mobs[index].extra.owner = Some(owner);
        game.inventory[0] = Some(ItemStack::new("minecraft:wolf_armor", 1));
        game.audio.capture = Some(Vec::new());
        assert!(game.interact_mob(target(7)).unwrap());
        assert_eq!(
            heard(game, "minecraft:item.armor.equip_wolf"),
            [(NEUTRAL, [2.5, 64.0, 2.5])]
        );
        game.mobs[index].extra.sitting = true;
        game.mobs[index].extra.set_body_damage(20);
        game.inventory[0] = Some(ItemStack::new("minecraft:armadillo_scute", 1));
        assert!(game.interact_mob(target(7)).unwrap());
        assert_eq!(
            heard(game, "minecraft:item.wolf_armor.repair"),
            [(NEUTRAL, [2.5, 64.0, 2.5])]
        );
    });
}

/// `Mob.attemptToShearEquipment`: `this.playSound(equippable.shearingSound())`
/// on the mob's own source.
#[test]
#[ignore = "daily"]
fn a_sheared_saddle_is_heard_on_the_mobs_source() {
    fixture(|game| {
        let index = spawn(game, "minecraft:pig", 7);
        game.mobs[index].set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
        game.inventory[0] = Some(ItemStack::new("minecraft:shears", 1));
        game.audio.capture = Some(Vec::new());
        game.shear_equipment(
            index,
            horizon_items::equipment::SADDLE,
            Some("minecraft:item.saddle.unequip"),
        );
        assert_eq!(
            heard(game, "minecraft:item.saddle.unequip"),
            [(NEUTRAL, [2.5, 64.0, 2.5])]
        );
    });
}

/// `Mob.attemptToShearEquipment`: shears take off what the worn stack's `equippable` says, and
/// leave a saddle or wolf armor without the component on.
#[test]
#[ignore = "daily"]
fn shears_take_off_what_the_component_says() {
    use horizon_core::nbt::Tag;
    fixture(|game| {
        let mut id = 7;
        for (kind, slot, plain) in [
            ("minecraft:pig", "saddle", "minecraft:saddle"),
            ("minecraft:llama", "body", "minecraft:white_carpet"),
            ("minecraft:wolf", "body", "minecraft:wolf_armor"),
            ("minecraft:happy_ghast", "body", "minecraft:white_harness"),
        ] {
            let mut bare = ItemStack::new(plain, 1);
            bare.data_mut().set_other(
                "!minecraft:equippable",
                Some(Tag::compound(Vec::<(&str, Tag)>::new())),
            );
            let mut stick = ItemStack::new("minecraft:stick", 1);
            stick.data_mut().set_other(
                "minecraft:equippable",
                Some(Tag::compound([
                    ("slot", Tag::String(slot.into())),
                    ("can_be_sheared", Tag::Byte(1)),
                ])),
            );
            for (worn, comes_off) in [
                (ItemStack::new(plain, 1), true),
                (bare, false),
                (stick, true),
            ] {
                id += 1;
                let index = spawn(game, kind, id);
                let owner = game.acting_player_uuid();
                game.mobs[index].extra.tame = true;
                game.mobs[index].extra.owner = Some(owner);
                let name = worn.item.clone();
                if slot == "saddle" {
                    game.mobs[index].set_saddle(Some(worn));
                } else {
                    game.mobs[index].extra.set_body_stack(Some(worn));
                }
                game.inventory[0] = Some(ItemStack::new("minecraft:shears", 1));
                let _ = game.interact_mob(target(id)).unwrap();
                let m = &game.mobs[index];
                let on = m.extra.saddled() || m.extra.body_id().is_some();
                assert_eq!(!on, comes_off, "{kind} {name} by {slot}");
                game.riding = None;
                game.mobs.clear();
            }
        }
    });
}

/// A mod that sends every mob to another level from `shear` and `animal_tame`.
struct Taker;
impl Taker {
    fn take(host: &mut dyn mod_api::ServerHost) -> mod_api::Flow {
        let tp = "execute in the_nether run tp @e[type=!minecraft:player] 8 100 8";
        assert!(host.commands().run_command(tp));
        mod_api::Flow::Continue
    }
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Taker {
    fn vanilla_game_event(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> mod_api::Flow {
        if event.event == "minecraft:shear" {
            return Self::take(host);
        }
        mod_api::Flow::Continue
    }
    fn animal_tame(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _event: &mut mod_api::AnimalTameEvent<'_>,
    ) -> mod_api::Flow {
        Self::take(host)
    }
}

/// A click goes on when a mod takes its mob away.
#[test]
#[ignore = "daily"]
fn a_mod_may_take_the_mob_away_during_a_click() {
    let mods = vec![mod_api::ModEntry::new("taker", Box::new(Taker))].into();
    mod_platform::testing::with_mods(mods, || {
        // A mod's commands run on a server with guests only.
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            playing(game);
            game.reset_entity_residency();
            let origin = horizon_core::position::ChunkPos::new(0, 0);
            game.block_ticks.add_empty_chunk(origin).unwrap();
            let back = game.enter_command_level(crate::game::Dim::Nether);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let _ = game.block_ticks.add_empty_chunk(origin);
            game.enter_command_level(back.expect("the fixture is in the overworld"));

            let index = spawn(game, "minecraft:pig", 7);
            game.mobs[index].set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
            game.inventory[0] = Some(ItemStack::new("minecraft:shears", 1));
            game.audio.capture = Some(Vec::new());
            game.shear_equipment(
                index,
                horizon_items::equipment::SADDLE,
                Some("minecraft:item.saddle.unequip"),
            );
            assert!(game.mobs.is_empty(), "the mod took the pig");
            assert_eq!(
                heard(game, "minecraft:item.saddle.unequip"),
                [(NEUTRAL, [2.5, 64.0, 2.5])]
            );

            for (id, kind, food) in [
                (8, "minecraft:wolf", "minecraft:bone"),
                (9, "minecraft:cat", "minecraft:cod"),
                (10, "minecraft:parrot", "minecraft:wheat_seeds"),
                (11, "minecraft:nautilus", "minecraft:pufferfish"),
            ] {
                spawn(game, kind, id);
                // Each roll may fail: one in ten tames a parrot.
                for _ in 0..200 {
                    if game.mobs.is_empty() {
                        break;
                    }
                    game.inventory[0] = Some(ItemStack::new(food, 1));
                    assert!(game.interact_mob(target(id)).unwrap(), "{kind}");
                }
                assert!(game.mobs.is_empty(), "the mod took the {kind}");
            }
        });
    });
}

/// `LivingEntity.onEquipItem` for armor put on through the horse's menu:
/// `playSeededSound` at its feet on its own source, unless it is silent.
#[test]
#[ignore = "daily"]
fn horse_armor_put_on_in_the_mount_menu_is_heard_at_the_horses_feet_on_its_source() {
    fixture(|game| {
        for silent in [false, true] {
            game.mobs.clear();
            let index = spawn(game, "minecraft:horse", 7);
            game.mobs[index].silent = silent;
            game.audio.capture = Some(Vec::new());
            game.mount_store(
                index,
                None,
                Some(Some(ItemStack::new("minecraft:iron_horse_armor", 1))),
                Vec::new(),
            );
            let sounds = game.audio.capture.take().unwrap();
            let equips: Vec<_> = sounds.iter().map(|s| (s.source, s.position)).collect();
            let expected = if silent {
                vec![]
            } else {
                vec![(NEUTRAL, [2.5, 64.0, 2.5])]
            };
            assert_eq!(equips, expected, "silent: {silent}: {sounds:?}");
        }
    });
}

/// `Equippable.equipOnTarget` and `Mob.createEquipmentSlotContainer`: what a
/// player puts on a mob is a guaranteed drop, and the save says so
/// (`/data get entity` of the vanilla server: `{saddle: 2.0f}`).
#[test]
#[ignore = "daily"]
fn gear_a_player_puts_on_a_mob_is_saved_as_a_guaranteed_drop() {
    use horizon_core::nbt::Tag;
    let guaranteed = || Tag::Float(2f32.to_bits());
    fixture(|game| {
        let saved = |game: &Game<'_>, index: usize| {
            horizon_client::entity_nbt::mob_to_nbt(
                &game.mobs[index],
                [0, 0, 0, 1],
                None,
                None,
                |_| None,
            )
            .get("drop_chances")
            .cloned()
        };
        let strider = spawn(game, "minecraft:strider", 7);
        assert_eq!(saved(game, strider), None);
        game.inventory[0] = Some(ItemStack::new("minecraft:saddle", 1));
        assert!(game.interact_mob(target(7)).unwrap());
        assert_eq!(
            saved(game, strider),
            Some(Tag::compound([("saddle", guaranteed())]))
        );
        // The horse's menu: the saddle first, then the armour beside it.
        let horse = spawn(game, "minecraft:horse", 8);
        let saddle = || Some(ItemStack::new("minecraft:saddle", 1));
        game.mount_store(horse, saddle(), Some(None), Vec::new());
        let armor = Some(ItemStack::new("minecraft:iron_horse_armor", 1));
        game.mount_store(horse, saddle(), Some(armor), Vec::new());
        assert_eq!(
            saved(game, horse),
            Some(Tag::compound([
                ("body", guaranteed()),
                ("saddle", guaranteed())
            ]))
        );
    });
}

/// `ArmorStandItem.useOn`: `level.playSound(null, …, ARMOR_STAND_PLACE,
/// SoundSource.BLOCKS, 0.75, 0.8)`, not the stand's own NEUTRAL.
#[test]
#[ignore = "daily"]
fn placing_an_armor_stand_is_heard_on_blocks() {
    fixture(|game| {
        let stack = ItemStack::new("minecraft:armor_stand", 1);
        let hit = Hit {
            pos: [3, 64, 3],
            face: [0, 1, 0],
            point: [3.5, 64.0, 3.5],
            inside: false,
        };
        game.audio.capture = Some(Vec::new());
        assert!(game.place_armor_stand(&hit, &stack));
        let sources: Vec<_> = heard(game, "minecraft:entity.armor_stand.place")
            .into_iter()
            .map(|(source, _)| source)
            .collect();
        assert_eq!(sources, [BLOCKS]);
    });
}

/// `ThrownTrident.tick`: a Loyalty trident starting back to its owner plays
/// `TRIDENT_RETURN` through its own `playSound`: NEUTRAL, as neither
/// `AbstractArrow` nor `ThrownTrident` overrides `getSoundSource`.
#[test]
#[ignore = "daily"]
fn a_returning_trident_is_heard_on_neutral() {
    fixture(|game| {
        let mut stack = ItemStack::new("minecraft:trident", 1);
        stack.data_mut().enchantments = [("minecraft:loyalty".into(), 3)].into_iter().collect();
        game.inventory[0] = Some(stack);
        game.release_trident(10);
        assert_eq!(game.tridents.len(), 1, "TridentItem.releaseUsing threw it");
        game.tridents[0].dealt_damage = true;
        game.audio.capture = Some(Vec::new());
        game.tick_tridents();
        let sources: Vec<_> = heard(game, "minecraft:item.trident.return")
            .into_iter()
            .map(|(source, _)| source)
            .collect();
        assert_eq!(sources, [NEUTRAL]);
    });
}

/// `AbstractCubeMob.dealDamage`: `playSound(SLIME_ATTACK, 1, pitch)` once the
/// hit lands, at the slime's feet on HOSTILE, and nothing from a silent one.
#[test]
#[ignore = "daily"]
fn a_slimes_attack_is_heard_at_its_feet_unless_silent() {
    use horizon_client::mobs::{Damage, MobEvent};
    const HOSTILE: usize = SoundSource::Hostile as usize;
    fixture(|game| {
        for silent in [false, true] {
            game.mobs.clear();
            let slime = spawn(game, "minecraft:slime", 7);
            game.mobs[slime].silent = silent;
            spawn(game, "minecraft:iron_golem", 8);
            game.audio.capture = Some(Vec::new());
            let strike = MobEvent::CubeHurtMob {
                cube: 7,
                target: 8,
                amount: 3.0,
                source: Damage::mob(7, [2.5, 64.0, 2.5]),
            };
            game.handle_mob_events(vec![strike]).unwrap();
            let expected = [(HOSTILE, [2.5, 64.0, 2.5])];
            assert_eq!(
                heard(game, "minecraft:entity.slime.attack"),
                expected[usize::from(silent)..],
                "silent: {silent}"
            );
        }
    });
}
