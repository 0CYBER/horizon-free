//! `player_give_stack` against a real LAN guest and `item_from_snbt` on the public host.

use super::{api_values::TryIntoApi, native_guest_turn_tests::with_guests};
use horizon_core::nbt::parse_snbt;
use mod_api::{Host, Identifier, ItemStack, PlayerDataRefusal, prelude::*};

fn api_item(game: &super::Game<'_>, snbt: &str) -> Option<ItemStack> {
    let host: &dyn Host = game;
    host.item_from_snbt(snbt)
}

/// What a mod reads from SNBT and writes back is the compound `ItemStack.CODEC` started
/// from, through the API's own stack and back.
#[test]
#[ignore = "daily"]
fn an_snbt_item_goes_through_the_api_unchanged() {
    with_guests(|game| {
        for snbt in [
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":5,"minecraft:enchantments":{"minecraft:sharpness":3},"minecraft:custom_name":"Blade","minecraft:lore":["one","two"],"minecraft:custom_data":{husksync:{v:1b}}}}"#,
            r#"{id:"minecraft:stone",count:64}"#,
            r#"{id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{potion:"minecraft:strong_healing"}}}"#,
            r#"{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:{raw:"Log"},author:"guest13",pages:[{raw:"one"}]}}}"#,
        ] {
            let engine = game
                .item_from_snbt(snbt)
                .unwrap_or_else(|| panic!("{snbt}"));
            let api = api_item(game, snbt).unwrap();
            assert_eq!(
                Some(&api),
                engine.clone().try_into_api().ok().as_ref(),
                "{snbt}"
            );
            let (tag, _) = parse_snbt(snbt).unwrap();
            assert_eq!(
                horizon_items::item_nbt::item_to_nbt_with_items(&engine, game.items()),
                tag,
                "{snbt}"
            );
        }
    });
}

/// This API refuses with None: text that is not one compound, text with anything but
/// whitespace after the compound, text over 2 MiB, nesting past 512 levels, air and an item
/// the world lacks, and a count outside 1 to 99.
#[test]
#[ignore = "daily"]
fn item_from_snbt_refuses_what_is_not_one_item_compound() {
    with_guests(|game| {
        let host: &dyn Host = game;
        let count = |snbt: &str| host.item_from_snbt(snbt).map(|s| s.count());
        assert_eq!(
            count(r#"{id:"stone"}"#),
            Some(1),
            "stone is minecraft:stone"
        );
        assert_eq!(count(r#"{id:"minecraft:stone",count:99}"#), Some(99));
        assert_eq!(count(r#"{id:"minecraft:stone",count:1}"#), Some(1));
        assert_eq!(
            count(r#"{id:"minecraft:stone",count:100}"#),
            None,
            "a count past 99 is refused, not clamped"
        );
        assert_eq!(count(r#"{id:"minecraft:stone",count:0}"#), None);
        assert_eq!(count(r#"{id:"minecraft:stone",count:-1}"#), None);
        assert_eq!(count(r#"{id:"minecraft:stone",count:"5"}"#), None);
        assert_eq!(count("  {id:\"minecraft:stone\"} \n"), Some(1));
        assert_eq!(count("stone"), None, "no compound");
        assert_eq!(count("-"), None, "no item");
        assert_eq!(count(r#"[{id:"minecraft:stone"}]"#), None);
        assert_eq!(
            count(r#"{id:"minecraft:stone"} x"#),
            None,
            "text after the compound"
        );
        assert_eq!(
            count(r#"{id:"minecraft:stone"}{id:"minecraft:stone"}"#),
            None
        );
        assert_eq!(count(r#"{id:"minecraft:air",count:1}"#), None);
        assert_eq!(count(r#"{id:"nomod:thing",count:1}"#), None);
        assert_eq!(count(r#"{count:1}"#), None);
        let item = r#"{id:"minecraft:stone"}"#;
        let padded = |len: usize| format!("{item}{}", " ".repeat(len - item.len()));
        assert_eq!(count(&padded(2 * 1024 * 1024)), Some(1), "2 MiB is read");
        assert_eq!(
            count(&padded(2 * 1024 * 1024 + 1)),
            None,
            "one byte more is not"
        );
        let nested = |levels: usize| {
            format!(
                r#"{{id:"minecraft:stone",components:{{"minecraft:custom_data":{{a:{}0{}}}}}}}"#,
                "[".repeat(levels),
                "]".repeat(levels)
            )
        };
        assert_eq!(count(&nested(8)), Some(1));
        assert_eq!(count(&nested(600)), None, "nested past 512 levels");
    });
}

/// A stack written with `item_to_snbt` reads back to the same stack with `item_from_snbt`,
/// and is the compound `ItemStack.CODEC` saves for it.
#[test]
#[ignore = "daily"]
fn item_to_snbt_reads_back_to_the_same_stack() {
    with_guests(|game| {
        let host: &dyn Host = game;
        for snbt in [
            r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":5,"minecraft:enchantments":{"minecraft:sharpness":3},"minecraft:custom_name":"Blade","minecraft:lore":["one","two"],"minecraft:custom_data":{husksync:{v:1b}}}}"#,
            r#"{id:"minecraft:stone",count:64}"#,
            r#"{id:"stone",count:99}"#,
            r#"{id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{potion:"minecraft:strong_healing"}}}"#,
            r#"{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:{raw:"Log"},author:"guest13",pages:[{raw:"one"}]}}}"#,
            r#"{id:"minecraft:shield",count:1,components:{"!minecraft:max_damage":{}}}"#,
        ] {
            let stack = host.item_from_snbt(snbt).unwrap_or_else(|| panic!("{snbt}"));
            let written = host.item_to_snbt(&stack).unwrap_or_else(|| panic!("{snbt}"));
            assert_eq!(host.item_from_snbt(&written).as_ref(), Some(&stack), "{written}");
            let engine = game.item_from_snbt(snbt).unwrap();
            assert_eq!(
                parse_snbt(&written).unwrap().0,
                horizon_items::item_nbt::item_to_nbt_with_items(&engine, game.items()),
                "{written}"
            );
            assert_eq!(host.item_to_snbt(&host.item_from_snbt(&written).unwrap()), Some(written));
        }
    });
}

/// `item_to_snbt` writes nothing for a stack the codec does not write or this world cannot
/// read back: air, an item the world lacks, and a count outside 1 to 99.
#[test]
#[ignore = "daily"]
fn item_to_snbt_refuses_what_cannot_be_read_back() {
    with_guests(|game| {
        let stone = game.item_from_snbt(r#"{id:"minecraft:stone"}"#).unwrap();
        let with = |item: &str, count: u32| {
            let mut stack = stone.clone();
            stack.item = item.into();
            stack.count = count;
            game.item_to_snbt(&stack)
        };
        assert!(with("minecraft:stone", 1).is_some());
        assert!(with("minecraft:stone", 99).is_some());
        assert_eq!(with("minecraft:stone", 0), None);
        assert_eq!(with("minecraft:stone", 100), None);
        assert_eq!(with("minecraft:air", 1), None);
        assert_eq!(with("nomod:thing", 1), None);
    });
}

/// `item_to_snbt` writes nothing when its text would not read back to the same item: numbers
/// SNBT has no literal for (at any depth), text over 2 MiB, and nesting past 512 levels.
#[test]
#[ignore = "daily"]
fn item_to_snbt_refuses_components_its_text_cannot_carry() {
    use horizon_core::nbt::{JavaString, Tag};
    with_guests(|game| {
        let host: &dyn Host = game;
        let written = |value: Tag| {
            let mut stack = api_item(game, r#"{id:"minecraft:stone"}"#).unwrap();
            let data = Tag::compound([("x", value)]);
            stack
                .set_components([(JavaString::from("minecraft:custom_data"), data)].into())
                .unwrap();
            let text = host.item_to_snbt(&stack)?;
            assert_eq!(host.item_from_snbt(&text), Some(stack), "reads back");
            Some(text.len())
        };
        let float = |v: f32| Tag::Float(v.to_bits());
        let double = |v: f64| Tag::Double(v.to_bits());
        for value in [
            float(1.5),
            float(f32::MAX),
            double(f64::MIN_POSITIVE),
            Tag::String("Infinityf".into()),
        ] {
            assert!(written(value.clone()).is_some(), "{value:?}");
        }
        for value in [
            float(f32::INFINITY),
            float(f32::NEG_INFINITY),
            float(f32::NAN),
            float(-0.0),
            double(f64::INFINITY),
            double(f64::NAN),
            double(-0.0),
            Tag::String(JavaString(vec![0xD800])),
            Tag::List(vec![Tag::compound([("deep", float(f32::INFINITY))])]),
        ] {
            assert_eq!(written(value.clone()), None, "{value:?}");
        }

        let text = |len: usize| Tag::String("a".repeat(len).as_str().into());
        let max = 2 * 1024 * 1024;
        let around = written(text(0)).unwrap();
        assert_eq!(written(text(max - around)), Some(max), "2 MiB is written");
        assert_eq!(written(text(max - around + 1)), None, "one byte more is not");

        let nested = |levels: usize| (0..levels).fold(Tag::Int(0), |tag, _| Tag::List(vec![tag]));
        assert!(written(nested(8)).is_some());
        assert_eq!(written(nested(600)), None, "nested past 512 levels");
    });
}

/// A given stack goes into the inventory where it fits, components and all; the rest is
/// thrown for the player alone, with no pickup delay.
#[test]
#[ignore = "daily"]
fn a_given_stack_fills_the_inventory_then_drops_for_its_player() {
    with_guests(|game| {
        let b = game.players().server_players()[1];
        let rock = r#"{id:"minecraft:stone",count:10,components:{"minecraft:custom_name":"Rock"}}"#;
        let named = api_item(game, rock).unwrap();
        let engine = game.item_from_snbt(rock).unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                let dirt = Some(horizon_client::items::ItemStack::new("minecraft:dirt", 64));
                g.inventory.iter_mut().for_each(|s| *s = dirt.clone());
                g.inventory[5] = Some(horizon_client::items::ItemStack {
                    count: 60,
                    ..engine.clone()
                });
            })
            .unwrap();
        let before = game.dropped.len();
        assert_eq!(b.give_stack(game, named.clone()), Ok(()));
        let g = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
        assert_eq!(g.inventory[5].as_ref().map(|s| s.count), Some(64));
        assert_eq!(game.dropped.len(), before + 1);
        let dropped = game.dropped.last().unwrap();
        assert_eq!(dropped.stack.count, 6);
        assert_eq!(dropped.stack.extra, engine.extra);
        assert_eq!(dropped.pickup_delay, 0, "no pickup delay");
        assert_eq!(
            dropped.target,
            Some(horizon_client::lan::playerdata::uuid_ints(13)),
            "only its player picks it up"
        );
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| g.inventory[7] = None)
            .unwrap();
        assert_eq!(b.give_stack(game, named), Ok(()));
        let g = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
        assert_eq!(g.inventory[7], Some(engine));
        // The whole stack fitted, so `GiveCommand.giveItem` flashes its fake item too.
        assert_eq!(game.dropped.len(), before + 2);
        let flash = game.dropped.last().unwrap();
        assert_eq!(flash.pickup_delay, 32767, "ItemEntity.setNeverPickUp");
        assert_eq!(flash.age, 5999, "ItemEntity.makeFakeItem");
    });
}

/// This API refuses a dead player with its own name and gives nothing.
#[test]
#[ignore = "daily"]
fn a_dead_player_is_given_nothing() {
    with_guests(|game| {
        let b = game.players().server_players()[1];
        let rock = api_item(game, r#"{id:"minecraft:stone",count:3}"#).unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_connection(13, |g| g.dead = true);
        let before = game.dropped.len();
        assert_eq!(b.give_stack(game, rock), Err(PlayerDataRefusal::Dead));
        assert_eq!(b.inventory_slots(game), Some(Vec::new()));
        assert_eq!(game.dropped.len(), before);
    });
}

/// Writing to a player in another level runs in that player's own level, so overflow from
/// `give_stack` drops into their current dimension rather than the hook's level.
#[test]
#[ignore = "daily"]
fn giving_to_a_player_in_another_level_drops_overflow_in_their_level() {
    with_guests(|game| {
        game.enter_level(super::Dim::Nether).unwrap();
        game.enter_level(super::Dim::Overworld).unwrap();
        let b = game.players().server_players()[1];
        let rock = r#"{id:"minecraft:stone",count:10,components:{"minecraft:custom_name":"Rock"}}"#;
        let named = api_item(game, rock).unwrap();
        let engine = game.item_from_snbt(rock).unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                g.dimension = super::Dim::Nether.id().into();
                let dirt = Some(horizon_client::items::ItemStack::new("minecraft:dirt", 64));
                g.inventory.iter_mut().for_each(|s| *s = dirt.clone());
            })
            .unwrap();
        let overworld_before = game.dropped.len();
        let chest = (3, 64, 5);
        game.as_guest(12, |game| {
            game.ender_items = vec![None; 27];
            game.open_ender_chest(chest);
            let Some(horizon_client::containers::BlockEntity::Chest(items)) =
                game.world.block_entities.get_mut(&chest)
            else {
                panic!("outer ender chest missing");
            };
            items[0] = Some(engine.clone());

            // Immediate PlayerRef write, then the UUID-based GiveRest at root commit.
            assert_eq!(b.give_stack(game, named.clone()), Ok(()));
            mod_api::HostTransaction::transaction(game, |game, _| {
                b.give_stack(game, named.clone())
            })
            .unwrap();
            assert_eq!(game.lan_acting, Some(12));
            assert_eq!(game.dim, super::Dim::Overworld);
            assert_eq!(game.ender_open.map(|(key, _)| key), Some(chest));
            let Some(horizon_client::containers::BlockEntity::Chest(items)) =
                game.world.block_entities.get(&chest)
            else {
                panic!("outer ender chest not restored");
            };
            assert_eq!(items[0].as_ref(), Some(&engine));
            game.close_ender_chest();
            game.container = None;
        })
        .unwrap();
        // A fake player in another level also resolves on UUID-based deferred effects at commit.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                g.kind = horizon_client::lan::guest::GuestKind::Fake;
            })
            .unwrap();
        mod_api::HostTransaction::transaction(game, |game, _| b.give_stack(game, named)).unwrap();
        assert_eq!(game.dim, super::Dim::Overworld);
        assert_eq!(
            game.dropped.len(),
            overworld_before,
            "overflow must not drop in the overworld"
        );
        game.enter_level(super::Dim::Nether).unwrap();
        assert!(!game.world.block_entities.contains_key(&chest));
        assert_eq!(game.dropped.len(), 3);
        for dropped in &game.dropped {
            assert_eq!(dropped.stack.count, 10);
            assert_eq!(dropped.stack.extra, engine.extra);
            assert_eq!(
                dropped.target,
                Some(horizon_client::lan::playerdata::uuid_ints(13))
            );
        }
    });
}

/// `item_to_snbt` writes the compound `item_from_snbt` reads back to the same stack, and
/// refuses air.
#[test]
#[ignore = "daily"]
fn item_to_snbt_reads_back_through_item_from_snbt() {
    with_guests(|game| {
        let host: &dyn Host = game;
        let stone = host
            .item_key(&Identifier::parse("minecraft:stone").unwrap())
            .unwrap();
        let stack = ItemStack::new(stone, 64).unwrap();
        let snbt = host.item_to_snbt(&stack).expect("stone writes");
        // A compound's keys come out in the tag's own order: check the entries, not their order.
        assert!(snbt.contains(r#"id:"minecraft:stone""#) && snbt.contains("count:64"));
        assert_eq!(host.item_from_snbt(&snbt), Some(stack));
        let air = host
            .item_key(&Identifier::parse("minecraft:air").unwrap())
            .unwrap();
        assert!(
            host.item_to_snbt(&ItemStack::new(air, 1).unwrap())
                .is_none()
        );
    });
}

/// `item_ids` lists every item the registry holds, once each, and finds the vanilla ones.
#[test]
#[ignore = "daily"]
fn item_ids_lists_every_registered_item() {
    with_guests(|game| {
        let host: &dyn Host = game;
        let ids = host.item_ids();
        assert_eq!(ids.len(), game.item_keys().len());
        let stone = Identifier::parse("minecraft:stone").unwrap();
        assert!(ids.contains(&stone));
        assert!(host.item_key(&stone).is_some());
    });
}

#[test]
#[ignore = "daily"]
fn item_json_roundtrips_plain_component_and_empty_stacks() {
    with_guests(|game| {
        let host: &dyn Host = game;
        assert_eq!(host.item_to_json(None).unwrap(), "{}");
        assert_eq!(host.item_from_json("{}").unwrap(), None);

        let plain = host
            .item_from_json(r#"{"id":"stone","count":16}"#)
            .unwrap()
            .unwrap();
        let plain_json: serde_json::Value =
            serde_json::from_str(&host.item_to_json(Some(&plain)).unwrap()).unwrap();
        assert_eq!(
            plain_json,
            serde_json::json!({"id": "minecraft:stone", "count": 16})
        );

        let sword_json = serde_json::json!({
            "id": "minecraft:diamond_sword",
            "count": 1,
            "components": {
                "minecraft:damage": 5,
                "minecraft:enchantments": {
                    "minecraft:sharpness": 3
                },
                "minecraft:custom_name": {
                    "text": "Blade",
                    "italic": false
                },
                "minecraft:minimum_attack_charge": 0.5,
                "!minecraft:max_damage": {}
            }
        });
        let sword = host
            .item_from_json(&sword_json.to_string())
            .unwrap()
            .unwrap();
        let encoded: serde_json::Value =
            serde_json::from_str(&host.item_to_json(Some(&sword)).unwrap()).unwrap();
        assert_eq!(encoded, sword_json);
    });
}

#[test]
#[ignore = "daily"]
fn item_json_decode_errors_name_the_failing_field() {
    with_guests(|game| {
        let host: &dyn Host = game;
        assert!(matches!(
            host.item_from_json("{"),
            Err(mod_api::ItemJsonError::InvalidJson { .. })
        ));
        assert_eq!(
            host.item_from_json(r#"{"count":1}"#).unwrap_err().field(),
            Some("id")
        );
        assert_eq!(
            host.item_from_json(r#"{"id":"nomod:missing"}"#)
                .unwrap_err()
                .field(),
            Some("id")
        );
        assert_eq!(
            host.item_from_json(r#"{"id":"minecraft:stone","count":100}"#)
                .unwrap_err()
                .field(),
            Some("count")
        );
        assert_eq!(
            host.item_from_json(
                r#"{"id":"minecraft:stone","components":{"minecraft:damage":true}}"#
            )
            .unwrap_err()
            .field(),
            Some("components.minecraft:damage")
        );
        assert_eq!(
            host.item_from_json(
                r#"{"id":"minecraft:stone","components":{"!minecraft:damage":true}}"#
            )
            .unwrap_err()
            .field(),
            Some("components.!minecraft:damage")
        );
    });
}
