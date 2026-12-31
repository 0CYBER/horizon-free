use super::*;
use horizon_client::{
    block_entity_item,
    containers::BlockEntity,
    item_data,
    items::{ItemStack, Items},
    mobs::raider,
    save,
};
use horizon_core::nbt::{Compound, Tag};
use horizon_world::registry::BlockStateId;

#[test]
fn contents_no_drop_took_spill_from_a_mods_box_only() {
    let pos = [0, 64, 0];
    let diamond = ItemStack::new("minecraft:diamond", 5);
    for (block, spilled) in [
        ("test:box", vec![diamond.clone()]),
        // A vanilla box loses them with its drop, as vanilla does.
        ("minecraft:shulker_box", Vec::new()),
    ] {
        let mut pending = Pending::default();
        pending.shulker.insert(pos, vec![(3, diamond.clone())]);
        assert_eq!(pending.take_leftover(pos, block), spilled, "{block}");
    }
}

#[test]
fn provenance_clearing_pending_drops_discards_the_shulker_shell_identity() {
    use horizon_core::provenance::StackId;
    let pos = [0, 64, 0];
    let mut pending = Pending::default();
    pending.shulker_ids.insert(pos, StackId::from_raw(17));
    pending.clear(pos);
    let mut next = ItemStack::new("minecraft:shulker_box", 1);
    pending.attach(&Items::empty(), pos, &mut next);
    assert!(!next.stack_id.is_tracked());
}

#[test]
fn provenance_shulker_break_preserves_typed_contents_when_copying_the_lock() {
    let pos = [0, 64, 0];
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.stack_id = horizon_core::provenance::StackId::new(17, 9);
    let mut pending = Pending::default();
    pending.record(
        pos,
        &BlockEntity::Chest(vec![Some(sword.clone())]),
        "minecraft:shulker_box",
        None,
        Some(&Tag::compound([(
            "items",
            Tag::String("minecraft:tripwire_hook".into()),
        )])),
        None,
    );
    assert!(pending.copied.contains_key(&pos));
    let mut shell = ItemStack::new("minecraft:shulker_box", 1);
    pending.attach(&Items::empty(), pos, &mut shell);
    let contents = &shell.data().unwrap().container;
    assert_eq!(contents.len(), 1);
    assert!(contents[0].1.stack_id.same_id(sword.stack_id));
}

#[test]
fn a_used_run_is_retold_in_place() {
    let spawn = |item: &str, x: f64| Spawn {
        mint_at: None,
        random: None,
        stack: ItemStack::new(item, 1),
        pos: [x, 0.0, 0.0],
        motion: None,
        delay: 10,
    };
    let mut spawns = vec![
        spawn("minecraft:stone", 0.0),
        spawn("minecraft:sweet_berries", 1.0),
        spawn("minecraft:sweet_berries", 2.0),
        spawn("minecraft:dirt", 3.0),
    ];
    let used = [UsedDrops {
        start: 1,
        end: 3,
        pos: [4, 64, 4],
        state: BlockStateId(0),
        table: "minecraft:harvest/sweet_berry_bush",
    }];
    retell_runs(&mut spawns, &used, |used, origin, drops| {
        assert_eq!(used.table, "minecraft:harvest/sweet_berry_bush");
        assert_eq!(origin, [4.5, 64.5, 4.5]);
        assert_eq!(drops.len(), 2);
        drops.remove(0);
        drops.push(ItemStack::new("minecraft:diamond", 1));
    });
    let items: Vec<(&str, f64)> = spawns.iter().map(|s| (&*s.stack.item, s.pos[0])).collect();
    assert_eq!(
        items,
        [
            ("minecraft:stone", 0.0),
            ("minecraft:sweet_berries", 1.0),
            ("minecraft:diamond", 2.0),
            ("minecraft:dirt", 3.0),
        ]
    );
}

#[test]
fn ominous_banner_survives_placement_save_and_drop() {
    let original = raider::ominous_banner();
    let Tag::Compound(components) = item_data::encode_components(&original).unwrap() else {
        panic!("banner components");
    };
    for block in ["minecraft:white_banner", "minecraft:white_wall_banner"] {
        let pos = (1, 64, 2);
        let fresh = BlockEntity::for_block(block).unwrap();
        let fresh = save::block_entity_encode::encode(pos, &fresh, block);
        let placed = block_entity_item::place(&fresh, &components, false);
        let (_, placed) = save::decode_block_entity(&placed).unwrap();
        let saved = save::block_entity_encode::encode(pos, &placed, block);
        let (_, loaded) = save::decode_block_entity(&saved).unwrap();
        let BlockEntity::Banner(banner) = &loaded else {
            panic!("placed banner");
        };
        assert_eq!(banner.layers.len(), item_data::OMINOUS_LAYERS.len());
        let mut pending = Pending::default();
        pending.record([pos.0, pos.1, pos.2], &loaded, block, None, None, None);
        let mut dropped = ItemStack::new("minecraft:white_banner", 1);
        pending.attach(&Items::empty(), [pos.0, pos.1, pos.2], &mut dropped);
        assert!(dropped.data().unwrap().ominous_banner);
        assert!(horizon_client::banner::tooltip_layers(&dropped).is_empty());
        assert_eq!(
            horizon_client::item_tooltip::name_line(&dropped, &|_| None),
            "Ominous Banner"
        );
        assert_eq!(
            horizon_client::item_tooltip::rarity(&dropped, "common"),
            "uncommon"
        );
        assert_eq!(
            item_data::encode_components(&dropped),
            Some(Tag::Compound(components.clone()))
        );
    }
}

fn named(name: &str) -> Compound {
    let mut patch = Compound::new();
    patch.insert("minecraft:custom_name".into(), Tag::String(name.into()));
    patch
}

fn names(stacks: &[ItemStack]) -> Vec<(u32, Option<String>)> {
    stacks
        .iter()
        .map(|s| {
            let name = s.data().and_then(|d| d.custom_name.as_ref());
            (s.count, name.map(|t| format!("{t:?}")))
        })
        .collect()
}

#[test]
fn every_piece_of_a_split_drop_carries_the_copied_components() {
    let at = [1, 2, 3];
    let items = Items::empty();
    let mut pending = Pending::default();
    pending.copied.insert(
        at,
        ("minecraft:player_head".to_owned(), named("Steve's head")),
    );
    let raw = vec![ItemStack::new("minecraft:player_head", 65)];
    let dropped = pending.attach_and_split(&items, at, raw);
    let got = names(&dropped);
    assert_eq!(got.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [64, 1]);
    assert!(got.iter().all(|(_, n)| n.is_some()), "{got:?}");
}

#[test]
fn a_broken_pot_drops_with_its_four_decorations() {
    let at = [1, 2, 3];
    let items = Items::empty();
    let mut pending = Pending::default();
    let sherd = |id: &str| Some(ItemStack::new(id, 1));
    let sides = [
        sherd("minecraft:angler_pottery_sherd"),
        sherd("minecraft:brick"),
        sherd("minecraft:skull_pottery_sherd"),
        sherd("minecraft:heart_pottery_sherd"),
    ];
    pending.pot.insert(at, sides.clone());
    let raw = vec![ItemStack::new("minecraft:decorated_pot", 1)];
    let dropped = pending.attach_and_split(&items, at, raw);
    assert_eq!(dropped.len(), 1);
    let kept = dropped[0]
        .data()
        .and_then(|d| d.pot_decorations.as_deref())
        .expect("the pot's decorations");
    assert_eq!(kept, &sides);
}

#[test]
fn a_shulker_box_s_contents_arrive_once() {
    let at = [1, 2, 3];
    let items = Items::empty();
    let mut pending = Pending::default();
    let contents = vec![(0, ItemStack::new("minecraft:diamond", 3))];
    pending.shulker.insert(at, contents.clone());
    let raw = vec![
        ItemStack::new("minecraft:shulker_box", 1),
        ItemStack::new("minecraft:shulker_box", 1),
    ];
    let dropped = pending.attach_and_split(&items, at, raw);
    let held: Vec<_> = dropped
        .iter()
        .map(|s| s.data().map_or(0, |d| d.container.len()))
        .collect();
    assert_eq!(held, [1, 0]);
    assert_eq!(dropped[0].data().unwrap().container, contents);
}

#[test]
fn a_second_result_of_the_same_item_keeps_its_own_components() {
    let at = [1, 2, 3];
    let items = Items::empty();
    let mut pending = Pending::default();
    pending.copied.insert(
        at,
        ("minecraft:player_head".to_owned(), named("Steve's head")),
    );
    let mut fixed = ItemStack::new("minecraft:player_head", 1);
    fixed.data_mut().custom_name = Some(Tag::String("Alex's head".into()));
    let expected_fixed = names(std::slice::from_ref(&fixed));
    let raw = vec![ItemStack::new("minecraft:player_head", 1), fixed];
    let dropped = pending.attach_and_split(&items, at, raw);
    assert_eq!(dropped.len(), 2);
    assert!(names(&dropped[..1])[0].1.is_some());
    assert_ne!(names(&dropped[..1]), expected_fixed);
    assert_eq!(names(&dropped[1..]), expected_fixed);
}
