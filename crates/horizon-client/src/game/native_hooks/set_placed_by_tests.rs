#![cfg(test)]
//! `BlockPart::set_placed_by` and `LevelRef::set_placed_by` across code placements,
//! transactions, player placements, and dispenser placements.
use crate::game::native_entity_refs::tests::{bind_local_player, run_fresh_cases, with_game_at};
use crate::game::{Game, GuestUse, Hit};
use horizon_client::{
    chunk::Chunk, containers::BlockEntity, items::ItemStack, motion::PlayerMotion,
};
use horizon_core::{
    geometry::{Direction, Vec3},
    nbt::{Compound, Tag},
};
use mod_api::{
    BlockEntityPart, BlockPart, BlockUpdateFlags, Hooks, HostTransaction, ItemPart,
    OnBlockPlacedByEvent, ServerHost, SetPlacedByEvent,
};
use std::sync::{Arc, Mutex};

const PEDESTAL: &str = "set_placed_probe:pedestal";

#[derive(Debug, PartialEq)]
struct BlockNotice {
    pos: [i32; 3],
    placer_present: bool,
    stack_item: Option<String>,
    stack_count: Option<u32>,
}

#[derive(Clone, Default)]
struct Probe {
    order: Arc<Mutex<Vec<&'static str>>>,
    block_notices: Arc<Mutex<Vec<BlockNotice>>>,
    item_notices: Arc<Mutex<Vec<[i32; 3]>>>,
    switch_slot: Arc<Mutex<bool>>,
}

/// The pedestal's block-entity part, kept a separate type from `Probe`: one
/// part type cannot attach twice to the same block.
#[derive(Clone, Default)]
struct ProbeEntity;

#[mod_api::horizon_part]
impl BlockPart for ProbeEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for ProbeEntity {
    fn block_entity(
        &self,
        _: mod_api::LevelSide<'_>,
        _: &mut mod_api::BlockEntityEvent<'_>,
    ) -> Option<Compound> {
        Some(Compound::from([("Init".into(), Tag::Int(0))]))
    }
}

#[mod_api::horizon_part]
impl BlockPart for Probe {
    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut SetPlacedByEvent<'_>) {
        self.order.lock().unwrap().push("block");
        assert_eq!(event.level.block_state(host, event.pos), Some(event.state));
        let stack_item = event.stack.as_ref().map(|s| s.item().id(host));
        let stack_count = event.stack.as_ref().map(|s| s.count());
        if let Some(entity) = host.block_entity(event.level, event.pos) {
            let label = event
                .stack
                .as_ref()
                .and_then(|s| s.components())
                .and_then(|c| c.as_nbt().get(&"minecraft:custom_name".into()).cloned())
                .unwrap_or_else(|| Tag::String("from-code".into()));
            assert_eq!(
                entity.merge_data(
                    host,
                    Compound::from([("Init".into(), Tag::Int(1)), ("Label".into(), label),]),
                ),
                Ok(true)
            );
        }
        self.block_notices.lock().unwrap().push(BlockNotice {
            pos: event.pos,
            placer_present: event.placer.is_some(),
            stack_item,
            stack_count,
        });
        if *self.switch_slot.lock().unwrap()
            && let Some(player) = host.players().acting_player()
        {
            assert!(player.set_selected_slot(host, 1));
        }
    }
}

#[mod_api::horizon_part]
impl ItemPart for Probe {
    fn on_block_placed_by(&self, host: &mut dyn ServerHost, event: &mut OnBlockPlacedByEvent<'_>) {
        self.order.lock().unwrap().push("item");
        let level = host.level("minecraft:overworld").unwrap();
        if event.stack.item().id(host) == PEDESTAL {
            let entity = host
                .block_entity(level, event.pos)
                .expect("pedestal block entity");
            assert_eq!(
                entity.data(host).unwrap().get(&"Init".into()),
                Some(&Tag::Int(1)),
                "BlockPart::set_placed_by must run before ItemPart::on_block_placed_by"
            );
        }
        self.item_notices.lock().unwrap().push(event.pos);
    }
}

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let kind = r.block_entity_type("pedestal").blocks(&[PEDESTAL]).build();
        r.block_entity_part(&kind, ProbeEntity).unwrap();
        for block in [
            PEDESTAL,
            "minecraft:shulker_box",
            "minecraft:wither_skeleton_skull",
            "minecraft:wither_skeleton_wall_skull",
        ] {
            let key = r.block_key(block);
            r.block_part(key, self.clone());
        }
        for item in [PEDESTAL, "minecraft:paper", "minecraft:shulker_box"] {
            let key = r.item_key(item);
            r.item_part(key, self.clone());
        }
    }
    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        event
            .blocks
            .push(mod_api::Block::new(PEDESTAL, "minecraft:stone"));
    }
}

fn place(game: &mut Game<'_>, pos: [i32; 3], stack: ItemStack) {
    *game.held_mut() = Some(stack);
    game.guest_use = Some(GuestUse::OnBlock(mod_api::Hand::Main));
    let [x, y, z] = pos;
    let hit = Hit {
        pos: [x, y - 1, z],
        face: [0, 1, 0],
        point: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
        inside: false,
    };
    assert!(game.use_hand(Some(&hit)).unwrap());
}

#[test]
#[ignore = "daily"]
fn block_part_set_placed_by_runs_from_code_transactions_and_items() {
    if run_fresh_cases(
        "game::native_hooks::set_placed_by_tests::block_part_set_placed_by_runs_from_code_transactions_and_items",
        "HORIZON_BLOCK_SET_PLACED_BY_CHILD",
        &["game"],
    ) {
        return;
    }
    let probe = Probe::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "set_placed_probe",
        Box::new(probe.clone()),
    )]
    .into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let pedestal = game.pack.assets.registry.default_state(PEDESTAL).unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(12.5, 64.0, 12.5)).unwrap());
        bind_local_player(game, 20, 456);
        game.lan_acting_fake = true;
        // `native_acting_player` mints the entity id from `native_acting_entity`,
        // which is 0 with no guest connection; the handle read must match it.
        game.lan_acting_entity = Some(0);
        game.lan_acting_name = Some("Placer".into());
        game.lan_acting_permission = Some(0);
        game.creative = false;
        game.yaw = 0.0;

        use crate::game::api_values::TryIntoApi;
        let level = game.level("minecraft:overworld").unwrap();
        let api_pedestal = pedestal.try_into_api().unwrap();

        // 1. Direct LevelRef::set_placed_by routes by block (even when stack is another item),
        //    delivers the read-only stack with no placer, and does not notify ItemPart.
        let mut paper = ItemStack::new("minecraft:paper", 3);
        paper.data_mut().custom_name = Some(Tag::String("Blueprint".into()));
        let api_paper = paper.try_into_api().unwrap();
        assert_eq!(
            game.level_set_block(
                level,
                [2, 64, 2],
                pedestal,
                BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
            ),
            Ok(true)
        );
        assert_eq!(
            level.set_placed_by(game, [2, 64, 2], Some(&api_paper)),
            Ok(true)
        );
        let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&(2, 64, 2)) else {
            panic!("pedestal entity missing");
        };
        assert_eq!(entity.nbt.get(&"Init".into()), Some(&Tag::Int(1)));
        assert_eq!(
            entity.nbt.get(&"Label".into()),
            Some(&Tag::String("Blueprint".into()))
        );
        assert!(probe.item_notices.lock().unwrap().is_empty());

        // 2. Writes inside BlockPart::set_placed_by join the caller's transaction and roll back on abort.
        assert_eq!(
            game.level_set_block(
                level,
                [4, 64, 2],
                pedestal,
                BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
            ),
            Ok(true)
        );
        let aborted: Result<(), ()> = game.transaction(|game, _tx| {
            assert_eq!(
                level.set_placed_by(game, [4, 64, 2], Some(&api_paper)),
                Ok(true)
            );
            let entity = game.block_entity(level, [4, 64, 2]).unwrap();
            assert_eq!(
                entity.data(game).unwrap().get(&"Init".into()),
                Some(&Tag::Int(1))
            );
            Err(())
        });
        assert_eq!(aborted, Err(()));
        let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&(4, 64, 2)) else {
            panic!("pedestal entity missing after abort");
        };
        assert_eq!(
            entity.nbt.get(&"Init".into()),
            Some(&Tag::Int(0)),
            "block part write must roll back with the caller's transaction"
        );
        assert!(!entity.nbt.contains_key(&"Label".into()));

        // 3. PlayerRef::place_block notifies BlockPart::set_placed_by with no placer and no stack,
        //    and does not notify ItemPart::on_block_placed_by.
        let player = game.native_acting_player().unwrap();
        assert_eq!(
            player.place_block(game, level, [6, 64, 2], api_pedestal, true),
            Ok(())
        );
        let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&(6, 64, 2)) else {
            panic!("player-placed pedestal entity missing");
        };
        assert_eq!(entity.nbt.get(&"Init".into()), Some(&Tag::Int(1)));
        assert_eq!(
            entity.nbt.get(&"Label".into()),
            Some(&Tag::String("from-code".into()))
        );
        assert!(probe.item_notices.lock().unwrap().is_empty());

        // 4. Block-item placement runs BlockPart::set_placed_by before ItemPart::on_block_placed_by,
        //    with the placing entity and pre-shrink stack, and without double-reporting.
        probe.order.lock().unwrap().clear();
        let mut pedestal_stack = ItemStack::new(PEDESTAL, 2);
        pedestal_stack.data_mut().custom_name = Some(Tag::String("Hand-placed".into()));
        place(game, [8, 64, 2], pedestal_stack);
        assert_eq!(*probe.order.lock().unwrap(), ["block", "item"]);
        assert_eq!(game.held().unwrap().count, 1);

        // 5. Dispenser block-item placement notifies BlockPart::set_placed_by with no placer
        //    before ItemPart::on_block_placed_by.
        probe.order.lock().unwrap().clear();
        let shulker = ItemStack::new("minecraft:shulker_box", 3);
        let left = game
            .dispense_item((9, 64, 6), Direction::East, shulker)
            .unwrap()
            .unwrap();
        assert_eq!(left.count, 2);
        assert_eq!(*probe.order.lock().unwrap(), ["block", "item"]);

        // 6. A callback that switches the selected slot does not redirect placement
        //    consumption: the source slot loses the placed item, the new slot is intact.
        *probe.switch_slot.lock().unwrap() = true;
        game.selected = 0;
        game.inventory[1] = Some(ItemStack::new("minecraft:diamond", 5));
        place(game, [12, 64, 2], ItemStack::new(PEDESTAL, 2));
        *probe.switch_slot.lock().unwrap() = false;
        assert_eq!(game.selected, 1, "the callback must have switched the slot");
        assert_eq!(
            game.inventory[0].as_ref().unwrap().count,
            1,
            "the placement source slot is consumed"
        );
        assert_eq!(
            game.inventory[1].as_ref().unwrap().count,
            5,
            "the newly selected slot is not consumed"
        );
        game.selected = 0;

        // 7. Unloaded position refuses cleanly and unsubscribed blocks fire no callback.
        assert_eq!(level.set_placed_by(game, [64, 64, 64], None), Ok(false));
        assert_eq!(
            game.level_set_block(level, [2, 64, 4], stone, BlockUpdateFlags::NONE),
            Ok(true)
        );
        assert_eq!(level.set_placed_by(game, [2, 64, 4], None), Ok(true));

        assert_eq!(
            *probe.block_notices.lock().unwrap(),
            [
                BlockNotice {
                    pos: [2, 64, 2],
                    placer_present: false,
                    stack_item: Some("minecraft:paper".into()),
                    stack_count: Some(3),
                },
                BlockNotice {
                    pos: [4, 64, 2],
                    placer_present: false,
                    stack_item: Some("minecraft:paper".into()),
                    stack_count: Some(3),
                },
                BlockNotice {
                    pos: [6, 64, 2],
                    placer_present: false,
                    stack_item: None,
                    stack_count: None,
                },
                BlockNotice {
                    pos: [8, 64, 2],
                    placer_present: true,
                    stack_item: Some(PEDESTAL.into()),
                    stack_count: Some(2),
                },
                BlockNotice {
                    pos: [10, 64, 6],
                    placer_present: false,
                    stack_item: Some("minecraft:shulker_box".into()),
                    stack_count: Some(3),
                },
                BlockNotice {
                    pos: [12, 64, 2],
                    placer_present: true,
                    stack_item: Some(PEDESTAL.into()),
                    stack_count: Some(2),
                },
            ]
        );
        assert_eq!(
            *probe.item_notices.lock().unwrap(),
            [[8, 64, 2], [10, 64, 6], [12, 64, 2]]
        );

        // 8. The fourth wither skull enqueues a wither BlockEvent. Processing it clears the
        //    pattern and drops the skull's listener, so BlockPart::set_placed_by must run first.
        let soul_sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:soul_sand")
            .unwrap();
        let skull = game
            .pack
            .assets
            .registry
            .default_state("minecraft:wither_skeleton_skull")
            .unwrap();
        let wall_skull = game
            .pack
            .assets
            .registry
            .default_state("minecraft:wither_skeleton_wall_skull")
            .unwrap();
        let api_skull = skull.try_into_api().unwrap();
        let api_wall_skull = wall_skull.try_into_api().unwrap();
        for (z, side_skull) in [(6, skull), (8, wall_skull), (10, skull)] {
            for pos in [[2, 65, z], [3, 65, z], [4, 65, z], [3, 64, z]] {
                game.world.set(pos[0], pos[1], pos[2], soul_sand).unwrap();
            }
            for pos in [[2, 66, z], [4, 66, z]] {
                game.world.set(pos[0], pos[1], pos[2], side_skull).unwrap();
            }
        }
        game.ui.difficulty = 2;
        assert_eq!(
            player.place_block(game, level, [3, 66, 6], api_skull, true),
            Ok(())
        );
        assert_eq!(
            level.place_block(game, [3, 66, 8], api_wall_skull, true),
            Ok(true)
        );
        assert_eq!(
            level.set_block(game, [3, 66, 10], api_skull, BlockUpdateFlags::NONE),
            Ok(true)
        );
        assert_eq!(level.set_placed_by(game, [3, 66, 10], None), Ok(true));
        {
            let notices = probe.block_notices.lock().unwrap();
            let tail = &notices[notices.len() - 3..];
            assert_eq!(
                tail[0].pos,
                [3, 66, 6],
                "PlayerRef::place_block missed the hook"
            );
            assert_eq!(
                tail[1].pos,
                [3, 66, 8],
                "LevelRef::place_block missed the hook"
            );
            assert_eq!(
                tail[2].pos,
                [3, 66, 10],
                "LevelRef::set_placed_by missed the hook"
            );
        }
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        assert_eq!(
            game.world.block(3, 66, 6),
            air,
            "the queued level event still clears the player-placed pattern"
        );
        assert_eq!(
            game.world.block(3, 66, 8),
            air,
            "the queued level event still clears the level-placed pattern"
        );
        assert_eq!(
            game.world.block(3, 66, 10),
            air,
            "the queued level event still clears the set_placed_by pattern"
        );
        assert_eq!(
            game.mobs
                .iter()
                .filter(|m| m.alive() && m.species() == horizon_client::mobs::Species::Wither)
                .count(),
            3,
            "all queued level events still summon a wither"
        );
    });
}
