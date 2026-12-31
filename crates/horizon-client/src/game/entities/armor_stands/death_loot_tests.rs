use super::*;

#[test]
fn loot_source_stacks_reach_dying_drops_and_obey_gates() {
    for (small, mob_drops) in [(false, true), (true, true), (false, false), (true, false)] {
        let mut stand = ArmorStand::new(42, Vec3::new(1.5, 64.0, -2.5), 0.0);
        stand.small = small;
        let dying = super::super::creatures::DyingDrops {
            entity: stand.id,
            kind: "minecraft:armor_stand",
            player: None,
            source: None,
            recently_hit: false,
            mint: None,
        };
        let mut called = false;
        let (dying, stacks) = armor_stand_dying_drops(&stand, mob_drops, dying, |table| {
            assert_eq!(table, "minecraft:entities/armor_stand");
            called = true;
            // A fake table source; no prepared vanilla resources or Game required.
            let stack = horizon_world::loot::LootStack {
                item: "minecraft:stick".into(),
                count: 3,
                damage: 0,
                enchantments: Vec::new(),
                potion: None,
                map: false,
                exploration: None,
                ominous_amplifier: None,
                stew_effects: Vec::new(),
                names: Vec::new(),
                components: Vec::new(),
            };
            let mut empty = stack.clone();
            empty.count = 0;
            vec![stack, empty]
        });
        assert_eq!(dying.entity, 42);
        assert_eq!(dying.kind, "minecraft:armor_stand");
        assert_eq!(called, !small && mob_drops);
        if !small && mob_drops {
            assert_eq!(stacks.len(), 1);
            assert_eq!(stacks[0].0.item.as_ref(), "minecraft:stick");
            assert_eq!(stacks[0].0.count, 3);
            assert_eq!(stacks[0].1, [1.5, 64.0, -2.5]);
        } else {
            assert!(stacks.is_empty());
        }
    }
}
