#[test]
fn menu_slot_changed_collects_writes_from_the_menus_part() {
    struct Quiet;
    #[mod_api::__subscriptions]
    impl Hooks for Quiet {}
    struct Machine;
    impl MenuPart for Machine {
        fn menu_subscribed(&self) -> &'static [Option<HookId>] {
            &[]
        }
        fn menu_slot_changed(&self, _: &dyn Host, event: &mut MenuSlotChangedEvent<'_>) {
            assert_eq!(event.changes.len(), 2);
            assert_eq!(event.changes[0].slot, 0);
            assert_eq!(event.changes[1].slot, 1);
            assert_eq!(event.context.player, Some(42));
            event.writes.push(MenuSlotWrite {
                slot: 2,
                stack: Some(ItemStack {
                    item: "minecraft:iron_ingot".into(),
                    count: 2,
                }),
            });
        }
    }
    install(vec![ModEntry::new("machine", Box::new(Quiet))].into());
    install_parts(Parts {
        menus: vec![leak(Machine)],
        ..Parts::default()
    });
    let stone = ItemStack {
        item: "minecraft:stone".into(),
        count: 1,
    };
    let coal = ItemStack {
        item: "minecraft:coal".into(),
        count: 1,
    };
    let changes = [
        MenuSlotChange {
            slot: 0,
            before: None,
            after: Some(stone.clone()),
        },
        MenuSlotChange {
            slot: 1,
            before: None,
            after: Some(coal.clone()),
        },
    ];
    let context = MenuSlotContext {
        player: Some(42),
        pos: None,
        slots: vec![vec![Some(stone), Some(coal), None]],
    };
    let mut writes = Vec::new();
    dispatch_menu_slot_changed(
        &TestHost,
        calls::MenuSlotChangedCall {
            menu: "test:menu",
            changes: &changes,
            context: &context,
            writes: &mut writes,
        },
    );
    assert!(
        writes
            == vec![MenuSlotWrite {
                slot: 2,
                stack: Some(ItemStack {
                    item: "minecraft:iron_ingot".into(),
                    count: 2,
                }),
            }]
    );
}
