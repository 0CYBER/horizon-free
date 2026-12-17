#![cfg(test)]
use super::Game;
use super::item_abilities::ability;
use horizon_client::items::ItemStack;
use horizon_client::mobs::Mob;
use horizon_core::geometry::{Direction, Vec3};
use horizon_core::use_animation::UseAnimation;
use mod_api::{CanPerformActionEvent, Hooks, Host, ItemPart, Registrar, RegistrationContext};
use std::sync::Arc;

/// A part of `item` that grants the abilities in `grants` and denies the ones in `denies`.
#[derive(Clone)]
struct Abilities {
    item: &'static str,
    grants: &'static [&'static str],
    denies: &'static [&'static str],
}

#[mod_api::horizon_part]
impl ItemPart for Abilities {
    fn can_perform_action(&self, _: &dyn Host, event: &mut CanPerformActionEvent<'_>) {
        if self.grants.contains(&event.ability) {
            event.can_perform = true;
        } else if self.denies.contains(&event.ability) {
            event.can_perform = false;
        }
    }
}

struct Mod(Vec<Abilities>);

#[mod_api::__subscriptions]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for part in &self.0 {
            let key = r.item_key(part.item);
            r.item_part(key, part.clone());
        }
    }
}

/// A serving level with one chunk of air and a pumpkin at (4, 64, 4).
fn field(game: &mut Game<'_>) {
    game.options.dedicated = Some(Vec::new());
    game.native_lifecycle
        .begin_open(mod_api::Authority::IntegratedServer);
    game.world = horizon_client::world::World::new(game.res.facts().air, 1);
    game.world
        .chunks
        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
    let pumpkin = game
        .pack
        .assets
        .registry
        .default_state("minecraft:pumpkin")
        .unwrap();
    game.world.set(4, 64, 4, pumpkin).unwrap();
}

fn block_name(game: &Game<'_>, pos: [i32; 3]) -> String {
    let state = game.world.block(pos[0], pos[1], pos[2]);
    game.res.facts().get(state).name.to_string()
}

fn add_sheep(game: &mut Game<'_>, x: f64) -> usize {
    let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
    game.next_entity += 1;
    game.mobs.push(Mob::new(
        game.next_entity,
        kind,
        Vec3::new(x, 64.0, 0.5),
        0.0,
    ));
    game.mobs.len() - 1
}

/// Right click on the sheep at `index` holding `stack`.
fn click_sheep(game: &mut Game<'_>, index: usize, stack: &ItemStack) -> bool {
    game.inventory[game.selected] = Some(stack.clone());
    let id = game.mobs[index].id as i32;
    game.interact_mob(Some(crate::game::InteractTarget {
        id,
        location: [0.0; 3],
    }))
    .unwrap()
}

const SHEARING: &[&str] = &[ability::SHEARS_HARVEST, ability::SHEARS_CARVE];

/// Parts that grant a sword `shield_block`, a stick the shears' two abilities, and take
/// both away from the shears and `shield_block` from the shield.
#[test]
#[ignore = "daily"]
fn parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item() {
    crate::game::in_own_process(
        "game::item_abilities_tests::parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item",
        parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item_isolated,
    );
}

fn parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item_isolated() {
    use crate::game::native_entity_refs::tests::with_game;
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "abilities",
        Box::new(Mod(vec![
            Abilities {
                item: "minecraft:diamond_sword",
                grants: &[ability::SHIELD_BLOCK],
                denies: &[],
            },
            Abilities {
                item: "minecraft:stick",
                grants: &[ability::SHEARS_CARVE],
                denies: &[],
            },
            Abilities {
                item: "minecraft:arrow",
                grants: &[ability::SHEARS_HARVEST],
                denies: &[ability::SHEARS_CARVE],
            },
            Abilities {
                item: "minecraft:shears",
                grants: &[],
                denies: SHEARING,
            },
            Abilities {
                item: "minecraft:shield",
                grants: &[],
                denies: &[ability::SHIELD_BLOCK],
            },
        ])),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            field(game);
            let sword = ItemStack::new("minecraft:diamond_sword", 1);
            let axe = ItemStack::new("minecraft:diamond_axe", 1);
            let shield = ItemStack::new("minecraft:shield", 1);

            // A sword the part lets block blocks as a bare `blocks_attacks` component does (no
            // block delay, one reduction of everything within 90 degrees), is held up for as
            // long as a shield, and shows the blocking pose.
            let granted = game
                .blocks_attacks(&sword)
                .expect("the part grants blocking");
            let again = game.blocks_attacks(&sword).unwrap();
            assert!(std::ptr::eq(granted.as_ref(), again.as_ref()));
            assert_eq!(granted.delay_seconds, 0.0);
            assert_eq!(granted.reductions.len(), 1);
            assert_eq!(granted.reductions[0].horizontal_angle, 90.0);
            drop(granted);
            assert_eq!(game.use_duration(&sword), 72_000);
            assert_eq!(game.item_use_animation(&sword), UseAnimation::Block);
            // An axe no part is attached to blocks nothing.
            assert!(game.blocks_attacks(&axe).is_none());
            assert_eq!(game.use_duration(&axe), 0);
            assert_eq!(game.item_use_animation(&axe), UseAnimation::None);
            // A shield whose part denies the ability no longer blocks nor is raised.
            assert!(game.blocks_attacks(&shield).is_none());
            assert_eq!(game.use_duration(&shield), 0);
            game.inventory[game.selected] = Some(shield.clone());
            assert!(!game.raise_shield(game.selected));
            game.inventory[game.selected] = Some(sword.clone());
            assert!(game.raise_shield(game.selected));

            // Shears carve a pumpkin only when the ability is not denied: a stick the part lets
            // carve does, and an item no part is attached to never does.
            let carve = |game: &mut Game<'_>, item: &str| {
                let held = ItemStack::new(item, 1);
                let carved = game
                    .use_pumpkin([4, 64, 4], [0, 1, 0], Some(&held))
                    .unwrap();
                (carved, block_name(game, [4, 64, 4]))
            };
            let pumpkin = "minecraft:pumpkin".to_string();
            assert_eq!(carve(game, "minecraft:arrow"), (false, pumpkin.clone()));
            assert_eq!(carve(game, "minecraft:shears"), (false, pumpkin.clone()));
            assert_eq!(carve(game, "minecraft:blaze_rod"), (false, pumpkin));
            assert_eq!(
                carve(game, "minecraft:stick"),
                (true, "minecraft:carved_pumpkin".to_string())
            );

            // A sheep, through a right click: the same.
            let stick = ItemStack::new("minecraft:arrow", 1);
            let shears = ItemStack::new("minecraft:shears", 1);
            let rod = ItemStack::new("minecraft:blaze_rod", 1);
            let sheep = add_sheep(game, 8.5);
            assert!(!click_sheep(game, sheep, &shears));
            assert!(!game.mobs[sheep].extra.sheared);
            assert!(!click_sheep(game, sheep, &rod));
            assert!(!game.mobs[sheep].extra.sheared);
            assert!(click_sheep(game, sheep, &stick));
            assert!(game.mobs[sheep].extra.sheared);

            // A dispenser at (7, 64, 0) facing a sheep at (8, 64, 0): the denied shears and the
            // rod are dropped instead of shearing it, the stick shears it.
            let sheep = add_sheep(game, 8.5);
            for held in [&shears, &rod] {
                game.dispense_item((7, 64, 0), Direction::East, held.clone())
                    .unwrap();
                assert!(!game.mobs[sheep].extra.sheared);
            }
            game.dispense_item((7, 64, 0), Direction::East, stick.clone())
                .unwrap();
            assert!(game.mobs[sheep].extra.sheared);
        });
    });
}

/// With no part attached to any item, vanilla's answers stand: a shield blocks after its
/// quarter second, shears carve, shear and are dispensed as shears, nothing else does.
#[test]
#[ignore = "daily"]
fn without_parts_the_vanilla_item_checks_stand() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        field(game);
        let shield = ItemStack::new("minecraft:shield", 1);
        let granted = game.blocks_attacks(&shield).expect("a shield blocks");
        assert_eq!(granted.delay_seconds, 0.25);
        drop(granted);
        assert_eq!(game.use_duration(&shield), 72_000);
        let sword = ItemStack::new("minecraft:diamond_sword", 1);
        assert!(game.blocks_attacks(&sword).is_none());
        assert_eq!(game.use_duration(&sword), 0);

        let stick = ItemStack::new("minecraft:stick", 1);
        let shears = ItemStack::new("minecraft:shears", 1);
        assert!(
            game.use_pumpkin([4, 64, 4], [0, 1, 0], Some(&stick))
                .is_ok_and(|carved| !carved)
        );
        assert_eq!(block_name(game, [4, 64, 4]), "minecraft:pumpkin");
        assert!(
            game.use_pumpkin([4, 64, 4], [0, 1, 0], Some(&shears))
                .unwrap()
        );
        assert_eq!(block_name(game, [4, 64, 4]), "minecraft:carved_pumpkin");

        let sheep = add_sheep(game, 8.5);
        assert!(!click_sheep(game, sheep, &stick));
        assert!(!game.mobs[sheep].extra.sheared);
        assert!(click_sheep(game, sheep, &shears));
        assert!(game.mobs[sheep].extra.sheared);
        let sheep = add_sheep(game, 8.5);
        game.dispense_item((7, 64, 0), Direction::East, stick)
            .unwrap();
        assert!(!game.mobs[sheep].extra.sheared);
        game.dispense_item((7, 64, 0), Direction::East, shears)
            .unwrap();
        assert!(game.mobs[sheep].extra.sheared);
    });
}

#[test]
#[ignore = "daily"]
fn parts_answer_the_abilities_at_every_site() {
    crate::game::in_own_process(
        "game::item_abilities_tests::parts_answer_the_abilities_at_every_site",
        parts_answer_the_abilities_at_every_site_isolated,
    );
}

fn parts_answer_the_abilities_at_every_site_isolated() {
    use mod_api::{BlockToolModificationEvent, Flow, ToolAbility};
    use std::sync::Mutex;

    struct SiteMod {
        parts: Vec<Abilities>,
        refuse_light: Arc<std::sync::atomic::AtomicBool>,
        seen_tool_players: Arc<Mutex<Vec<(ToolAbility, Option<u32>)>>>,
        seen_abilities: Arc<Mutex<Vec<String>>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for SiteMod {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            for part in &self.parts {
                let key = r.item_key(part.item);
                r.item_part(key, part.clone());
            }
        }
        fn block_tool_modification(
            &self,
            host: &dyn Host,
            event: &mut BlockToolModificationEvent<'_>,
        ) -> Flow {
            *self.seen_abilities.lock().unwrap() = host.item_abilities();
            self.seen_tool_players
                .lock()
                .unwrap()
                .push((event.tool.ability, event.tool.player));
            if event.tool.ability == ToolAbility::FirestarterLight
                && self.refuse_light.load(std::sync::atomic::Ordering::SeqCst)
            {
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }

    let refuse_light = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen_tool_players = Arc::new(Mutex::new(Vec::new()));
    let seen_abilities = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "item_abilities_all_sites_test",
        Box::new(SiteMod {
            parts: vec![
                Abilities {
                    item: "minecraft:stick",
                    grants: &[
                        ability::SWORD_SWEEP,
                        ability::FIRESTARTER_LIGHT,
                        ability::SHEARS_TRIM,
                    ],
                    denies: &[],
                },
                Abilities {
                    item: "minecraft:diamond_sword",
                    grants: &[],
                    denies: &[ability::SWORD_SWEEP],
                },
                Abilities {
                    item: "minecraft:fire_charge",
                    grants: &[],
                    denies: &[ability::FIRESTARTER_LIGHT],
                },
            ],
            refuse_light: Arc::clone(&refuse_light),
            seen_tool_players: Arc::clone(&seen_tool_players),
            seen_abilities: Arc::clone(&seen_abilities),
        }),
    )]
    .into();

    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        crate::game::native_entity_refs::tests::with_game(|game| {
            field(game);
            let position = Vec3::new(0.5, 64.0, 0.5);
            let mut player = super::PlayerMotion::new(game.motion, position).unwrap();
            player.ground.on_ground = true;
            player.speed = 0.1;
            game.player = Some(player);
            game.previous_position = position;

            // 1. sword_sweep: granted on stick, denied on diamond sword; vanilla iron sword sweeps
            //    and vanilla arrow does not.
            *game.held_mut() = Some(ItemStack::new("minecraft:stick", 1));
            assert!(game.sweep_decision(1.0, false, "minecraft:pig"));
            *game.held_mut() = Some(ItemStack::new("minecraft:diamond_sword", 1));
            assert!(!game.sweep_decision(1.0, false, "minecraft:pig"));
            *game.held_mut() = Some(ItemStack::new("minecraft:iron_sword", 1));
            assert!(game.sweep_decision(1.0, false, "minecraft:pig"));
            *game.held_mut() = Some(ItemStack::new("minecraft:arrow", 1));
            assert!(!game.sweep_decision(1.0, false, "minecraft:pig"));

            // 2. shears_trim: stick granted shears_trim crops cave vines; vanilla arrow does not.
            let vines = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cave_vines")
                .unwrap();
            game.world.set(4, 65, 4, vines).unwrap();
            let arrow = ItemStack::new("minecraft:arrow", 1);
            assert!(!game.shears_crop([4, 65, 4], &arrow).unwrap());
            let stick = ItemStack::new("minecraft:stick", 1);
            assert!(game.shears_crop([4, 65, 4], &stick).unwrap());

            // 3. firestarter_light:
            //    - flint and steel lights an unlit campfire through block_tool_modification,
            //      which can refuse it;
            //    - a fire charge denied firestarter_light lights nothing;
            //    - a stick granted firestarter_light primes TNT;
            //    - a dispenser's flint and steel lights through block_tool_modification with
            //      ToolUse.player == None.
            let unlit_campfire = {
                let mut st = game
                    .pack
                    .assets
                    .registry
                    .state(
                        game.pack
                            .assets
                            .registry
                            .default_state("minecraft:campfire")
                            .unwrap(),
                    )
                    .unwrap()
                    .clone();
                st.properties.insert("lit".into(), "false".into());
                st.properties.insert("waterlogged".into(), "false".into());
                game.pack.assets.registry.resolve(&st).unwrap()
            };
            game.world.set(5, 64, 5, unlit_campfire).unwrap();

            let flint = ItemStack::new("minecraft:flint_and_steel", 1);
            let fire_charge = ItemStack::new("minecraft:fire_charge", 1);
            let player_id = game.player.is_some().then(|| game.own_entity_id() as u32);

            // Denied fire_charge lights nothing (does not even invoke block_tool_modification).
            assert!(
                game.fire_starter_lit(
                    [5, 64, 5],
                    [0, 1, 0],
                    [5.5, 64.5, 5.5],
                    player_id,
                    horizon_client::first_person::Hand::Main,
                    &fire_charge,
                )
                .is_none()
            );

            // Refused via block_tool_modification cancels flint and steel.
            refuse_light.store(true, std::sync::atomic::Ordering::SeqCst);
            assert!(
                game.fire_starter_lit(
                    [5, 64, 5],
                    [0, 1, 0],
                    [5.5, 64.5, 5.5],
                    player_id,
                    horizon_client::first_person::Hand::Main,
                    &flint,
                )
                .is_none()
            );

            // Allowed flint and steel lights the campfire.
            refuse_light.store(false, std::sync::atomic::Ordering::SeqCst);
            let lit = game.fire_starter_lit(
                [5, 64, 5],
                [0, 1, 0],
                [5.5, 64.5, 5.5],
                player_id,
                horizon_client::first_person::Hand::Main,
                &flint,
            );
            assert!(lit.is_some());

            // Dispenser's flint and steel lights the campfire with ToolUse.player == None.
            game.world.set(8, 64, 0, unlit_campfire).unwrap();
            seen_tool_players.lock().unwrap().clear();
            game.dispense_item((7, 64, 0), Direction::East, flint.clone())
                .unwrap();
            assert_eq!(
                game.pack
                    .assets
                    .registry
                    .state(game.world.block(8, 64, 0))
                    .and_then(|s| s.properties.get("lit"))
                    .map(String::as_str),
                Some("true")
            );
            assert_eq!(
                *seen_tool_players.lock().unwrap(),
                vec![(ToolAbility::FirestarterLight, None)]
            );

            // Hand lighting through use_tool: an arrow (no grant) leaves the
            // campfire unlit, a stick granted firestarter_light lights it, and
            // the granted stick still places no fire on a dirt face.
            game.forced_hit = Some(super::Hit {
                pos: [5, 64, 5],
                face: [0, 1, 0],
                point: [5.5, 65.0, 5.5],
                inside: false,
            });
            *game.held_mut() = Some(arrow.clone());
            assert!(matches!(
                game.use_tool(&arrow, true).unwrap(),
                horizon_client::first_person::UseResult::Pass
            ));
            assert_eq!(
                game.pack
                    .assets
                    .registry
                    .state(game.world.block(5, 64, 5))
                    .and_then(|s| s.properties.get("lit"))
                    .map(String::as_str),
                Some("false")
            );
            *game.held_mut() = Some(stick.clone());
            assert!(matches!(
                game.use_tool(&stick, true).unwrap(),
                horizon_client::first_person::UseResult::Success { .. }
            ));
            assert_eq!(
                game.pack
                    .assets
                    .registry
                    .state(game.world.block(5, 64, 5))
                    .and_then(|s| s.properties.get("lit"))
                    .map(String::as_str),
                Some("true")
            );
            let dirt = game
                .pack
                .assets
                .registry
                .default_state("minecraft:dirt")
                .unwrap();
            game.world.set(6, 64, 5, dirt).unwrap();
            game.forced_hit = Some(super::Hit {
                pos: [6, 64, 5],
                face: [0, 1, 0],
                point: [6.5, 65.0, 5.5],
                inside: false,
            });
            assert!(matches!(
                game.use_tool(&stick, true).unwrap(),
                horizon_client::first_person::UseResult::Pass
            ));
            assert_eq!(block_name(game, [6, 65, 5]), "minecraft:air");

            // Stick granted firestarter_light primes TNT in survival without being consumed,
            // while denied fire_charge does not.
            let tnt = game
                .pack
                .assets
                .registry
                .default_state("minecraft:tnt")
                .unwrap();
            game.world.set(0, 64, 2, tnt).unwrap();
            game.forced_hit = Some(super::Hit {
                pos: [0, 64, 2],
                face: [0, 0, -1],
                point: [0.5, 64.5, 2.0],
                inside: false,
            });
            game.creative = false;
            game.tnts.clear();
            *game.held_mut() = Some(fire_charge.clone());
            assert!(!game.ignite_tnt(&fire_charge).unwrap());
            assert!(game.tnts.is_empty());
            *game.held_mut() = Some(stick.clone());
            assert!(game.ignite_tnt(&stick).unwrap());
            assert_eq!(game.tnts.len(), 1);
            assert_eq!(
                game.held().as_ref().map(|s| (&*s.item, s.count)),
                Some(("minecraft:stick", 1)),
                "granted firestarter_light stack must survive priming TNT in survival"
            );

            // 4. host.item_abilities() returns all 14 ability names, sorted.
            let abilities = seen_abilities.lock().unwrap().clone();
            assert_eq!(abilities, ability::names());
            assert_eq!(abilities.len(), 14);
            let mut sorted = abilities.clone();
            sorted.sort();
            assert_eq!(abilities, sorted);

            // 5. Remote prediction: a granted firestarter_light stick on a non-lightable
            //    block returns PASS (false) so the off hand can act, lights an unlit campfire
            //    (true), and vanilla flint_and_steel still ends the click on FAIL (true).
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "firestarter-pred").unwrap();
            game.remote.as_mut().unwrap().entity_id = 7;
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(5.5, 65.0, 4.5))
                    .unwrap(),
            );
            game.world.set(6, 64, 5, dirt).unwrap();
            game.world.set(6, 65, 5, dirt).unwrap();
            *game.held_mut() = Some(stick.clone());
            game.offhand = Some(ItemStack::new("minecraft:torch", 1));
            game.forced_hit = Some(super::Hit {
                pos: [6, 64, 5],
                face: [0, 1, 0],
                point: [6.5, 65.0, 5.5],
                inside: false,
            });
            assert!(
                !game.remote_use_block(horizon_client::first_person::Hand::Main),
                "granted firestarter_light stack on dirt must PASS so off hand can proceed"
            );
            *game.held_mut() = Some(flint.clone());
            assert!(
                game.remote_use_block(horizon_client::first_person::Hand::Main),
                "vanilla flint_and_steel FAIL must still end the click"
            );
            game.world.set(5, 64, 5, unlit_campfire).unwrap();
            *game.held_mut() = Some(stick.clone());
            game.forced_hit = Some(super::Hit {
                pos: [5, 64, 5],
                face: [0, 1, 0],
                point: [5.5, 65.0, 5.5],
                inside: false,
            });
            assert!(
                game.remote_use_block(horizon_client::first_person::Hand::Main),
                "granted firestarter_light stack on unlit campfire must predict SUCCESS"
            );
        });
    });
}
