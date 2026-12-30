#[test]
fn hashed_stacks_go_to_an_older_side_and_back_in_its_ids() {
    let old = ServerVersion::V1_21_5.ids().unwrap();
    // An item whose id moved since 1.21.5.
    let moved = (1..2000)
        .find(|&id| old.item.down(id).is_some_and(|there| there != id))
        .unwrap();
    let hashed = Some(Hashed {
        item: moved,
        count: 3,
        added: Vec::new(),
        removed: Vec::new(),
    });
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        HashedSlot::write(&hashed, &mut w);
    }
    let _up = ids::renumbering(old, Way::Up);
    assert_eq!(HashedSlot::read(&mut Reader::new(&w.data)).unwrap(), hashed);
}

/// A stack's text (custom name, lore, written-book pages) takes the <=1.21.4 event
/// spelling when written down, and keeps the pinned spelling for a pinned client.
#[test]
fn item_text_takes_the_older_event_spelling_when_written_down() {
    let click = Tag::compound([
        ("text", Tag::String("x".into())),
        (
            "click_event",
            Tag::compound([
                ("action", Tag::String("run_command".into())),
                ("command", Tag::String("/say hi".into())),
            ]),
        ),
    ]);
    let mut stack = Stack::new(1, 1);
    stack.added = vec![
        (component::CUSTOM_NAME, Component::Text(click.clone())),
        (component::LORE, Component::Lore(vec![click.clone()])),
        (
            component::WRITTEN_BOOK_CONTENT,
            Component::WrittenBook(WrittenBook {
                title: "t".into(),
                title_filtered: None,
                author: "a".into(),
                generation: 0,
                pages: vec![click],
                pages_filtered: vec![None],
                resolved: true,
            }),
        ),
    ];
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
        Template::write(&stack, &mut wire);
    }
    let written = String::from_utf8_lossy(&wire.data);
    assert!(written.contains("clickEvent"), "{written}");
    assert!(!written.contains("click_event"), "{written}");
    let mut pinned = Writer::new();
    Template::write(&stack, &mut pinned);
    let written = String::from_utf8_lossy(&pinned.data);
    assert!(written.contains("click_event"), "{written}");
}

#[test]
fn an_older_servers_repairable_items_take_pinned_ids_and_back() {
    let old = ServerVersion::V1_21_11.ids().unwrap();
    // A HolderSet<Item> in 1.21.11 ids: emerald 899 (1036 pinned), stone 1.
    let mut stored = Writer::new();
    stored.varint(3);
    stored.varint(899);
    stored.varint(1);
    let mut stack = Stack::new(1, 1);
    stack
        .added
        .push((component::REPAIRABLE, Component::Raw(stored.data)));
    let mut wire = Writer::new();
    Template::write(&stack, &mut wire);
    let pinned = {
        let _up = ids::renumbering(old, Way::Up);
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    let mut want = Writer::new();
    want.varint(3);
    want.varint(1036);
    want.varint(1);
    assert_eq!(
        pinned.added,
        vec![(component::REPAIRABLE, Component::Raw(want.data))]
    );
    // Back down for the older client, and up again: the same pinned set.
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        Template::write(&pinned, &mut wire);
    }
    let _up = ids::renumbering(old, Way::Up);
    let back = Template::read(&mut Reader::new(&wire.data)).unwrap();
    assert_eq!(back.added, pinned.added);
}

#[test]
fn repairable_down_write_keeps_only_direct_counterparts() {
    let old = ServerVersion::V1_21_11.ids().unwrap();
    // Pinned 278 has no 1.21.11 counterpart (its stand-in is 817, 687 there):
    // written down, it drops out instead of becoming a repair material.
    let mut stored = Writer::new();
    stored.varint(3); // two entries
    stored.varint(278);
    stored.varint(817);
    let mut stack = Stack::new(1, 1);
    stack
        .added
        .push((component::REPAIRABLE, Component::Raw(stored.data)));
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        Template::write(&stack, &mut wire);
    }
    let read = Template::read(&mut Reader::new(&wire.data)).unwrap();
    let mut want = Writer::new();
    want.varint(2); // one entry left
    want.varint(687);
    assert_eq!(
        read.added,
        vec![(component::REPAIRABLE, Component::Raw(want.data))]
    );
}

#[test]
fn an_older_servers_damage_resistant_types_take_pinned_ids_and_back() {
    // Damage types are a synchronised registry: this fake maps pinned 5 to the
    // client's 7, and pinned 999 to its generic stand-in (0) downward, as the
    // real synced maps do.
    struct DamageTypes;
    impl ids::SyncedIds for DamageTypes {
        fn down(&self, registry: &str, id: i32) -> Option<i32> {
            match (registry, id) {
                ("minecraft:damage_type", 5) => Some(7),
                ("minecraft:damage_type", 999) => Some(0),
                _ => Some(id),
            }
        }
        fn up(&self, registry: &str, id: i32) -> i32 {
            match (registry, id) {
                ("minecraft:damage_type", 7) => 5,
                _ => id,
            }
        }
    }
    let synced: Arc<dyn ids::SyncedIds> = Arc::new(DamageTypes);
    let old = ServerVersion::V26_2.ids().unwrap();
    // A HolderSet<DamageType> in 26.2 synced ids: type 7 there is pinned 5.
    let mut stored = Writer::new();
    stored.varint(2);
    stored.varint(7);
    let mut stack = Stack::new(1, 1);
    stack
        .added
        .push((component::DAMAGE_RESISTANT, Component::Raw(stored.data)));
    let mut wire = Writer::new();
    Template::write(&stack, &mut wire);
    let pinned = {
        let _up = ids::renumbering(old, Way::Up);
        let _reading = ids::synced_reading(synced.clone());
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    let mut want = Writer::new();
    want.varint(2);
    want.varint(5);
    assert_eq!(
        pinned.added,
        vec![(component::DAMAGE_RESISTANT, Component::Raw(want.data))]
    );
    // Back down for the older client, and up again. A pinned type it lacks (999)
    // becomes its generic stand-in (0) on the way down, as the real synced maps
    // do, instead of dropping out of the set.
    let mut with_missing = pinned.clone();
    with_missing.added[0].1 = {
        let mut set = Writer::new();
        set.varint(3);
        set.varint(5);
        set.varint(999);
        Component::Raw(set.data)
    };
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        let _writing = ids::synced(synced.clone());
        Template::write(&with_missing, &mut wire);
    }
    let back = {
        let _up = ids::renumbering(old, Way::Up);
        let _reading = ids::synced_reading(synced.clone());
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    let mut want_back = Writer::new();
    want_back.varint(3);
    want_back.varint(5);
    want_back.varint(0);
    assert_eq!(
        back.added,
        vec![(component::DAMAGE_RESISTANT, Component::Raw(want_back.data))]
    );
    // The tag form passes through both ways unchanged.
    let mut tagged = Stack::new(1, 1);
    let mut tagset = Writer::new();
    tagset.varint(0);
    tagset.string("minecraft:bypasses_armor");
    tagged
        .added
        .push((component::DAMAGE_RESISTANT, Component::Raw(tagset.data)));
    let mut wire = Writer::new();
    Template::write(&tagged, &mut wire);
    let up = {
        let _up = ids::renumbering(old, Way::Up);
        let _reading = ids::synced_reading(synced.clone());
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    assert_eq!(up.added, tagged.added);
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        let _writing = ids::synced(synced.clone());
        Template::write(&up, &mut wire);
    }
    let _up = ids::renumbering(old, Way::Up);
    let _reading = ids::synced_reading(synced);
    let back = Template::read(&mut Reader::new(&wire.data)).unwrap();
    assert_eq!(back.added, tagged.added);
}

#[test]
fn potion_custom_effects_written_down_drop_the_pinned_only_effect() {
    let old = ServerVersion::V1_21_8.ids().unwrap();
    fn details(w: &mut Writer) {
        w.varint(0);
        w.varint(100);
        w.bool(false);
        w.bool(false);
        w.bool(false);
        w.bool(false);
    }
    let mut rest = Writer::new();
    rest.varint(2);
    rest.varint(5);
    details(&mut rest);
    rest.varint(39);
    details(&mut rest);
    rest.bool(false); // no custom name
    let mut stack = Stack::new(1, 1);
    stack.added.push((
        component::POTION_CONTENTS,
        Component::Potion {
            potion: None,
            color: None,
            rest: rest.data,
        },
    ));
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        Template::write(&stack, &mut wire);
    }
    let back = {
        let _up = ids::renumbering(old, Way::Up);
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    let mut want_rest = Writer::new();
    want_rest.varint(1);
    want_rest.varint(5);
    details(&mut want_rest);
    want_rest.bool(false);
    assert_eq!(
        back.added,
        vec![(
            component::POTION_CONTENTS,
            Component::Potion {
                potion: None,
                color: None,
                rest: want_rest.data,
            }
        )]
    );
}

/// 26.3's `Potions` ends at `infested` (45); 26.4's `freezing` (46) and `long_freezing` (47) follow it.
#[test]
fn a_potion_an_older_client_lacks_is_written_as_no_potion() {
    let written = |version: ServerVersion, potion: i32| {
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        let contents = Component::Potion {
            potion: Some(potion),
            color: None,
            rest: Vec::new(),
        };
        let mut w = Writer::new();
        write_value(component::POTION_CONTENTS, &contents, &mut w);
        w.data
    };
    // Potion, colour, custom effects, and the custom name 1.21.1 has no field for.
    for lacked in [46, 47] {
        assert_eq!(written(ServerVersion::V26_3, lacked), [0, 0, 0, 0]);
        assert_eq!(written(ServerVersion::V1_21_8, lacked), [0, 0, 0, 0]);
        assert_eq!(written(ServerVersion::V1_21_1, lacked), [0, 0, 0]);
    }
    assert_eq!(written(ServerVersion::V26_3, 45), [1, 45, 0, 0, 0]);
    assert_eq!(written(ServerVersion::V1_21_1, 45), [1, 45, 0, 0]);
    assert_eq!(written(ServerVersion::V26_4, 46), [1, 46, 0, 0, 0]);
}

#[test]
fn an_older_servers_typed_entity_data_takes_pinned_ids_and_back() {
    let old = ServerVersion::V1_21_11.ids().unwrap();
    // 1.21.11 wire bytes: block_entity_data kind 58 (62 pinned) over chest (26 there,
    // 25 pinned), entity_data kind 56 (60 pinned) over a zombie (150 there, 154 pinned),
    // bees kind 75 (79 pinned) with a zombie occupant.
    let mut bed = Writer::new();
    bed.varint(26);
    bed.bytes(&[0]);
    let mut ed = Writer::new();
    ed.varint(150);
    ed.bytes(&[0]);
    let mut bees = Writer::new();
    bees.varint(1);
    bees.varint(150);
    bees.bytes(&[0]);
    bees.varint(10);
    bees.varint(20);
    let mut stack = Stack::new(1, 1);
    let mut unknown = Writer::new();
    unknown.varint(99999);
    unknown.bytes(&[0]);
    stack.added = vec![
        (58, Component::Raw(bed.data)),
        (56, Component::Raw(ed.data)),
        (75, Component::Raw(bees.data)),
        // An entity type with no pinned counterpart: the datum drops out whole.
        (56, Component::Raw(unknown.data)),
    ];
    let mut wire = Writer::new();
    Template::write(&stack, &mut wire);
    let pinned = {
        let _up = ids::renumbering(old, Way::Up);
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    let mut want_bed = Writer::new();
    want_bed.varint(25);
    want_bed.bytes(&[0]);
    let mut want_ed = Writer::new();
    want_ed.varint(156);
    want_ed.bytes(&[0]);
    let mut want_bees = Writer::new();
    want_bees.varint(1);
    want_bees.varint(156);
    want_bees.bytes(&[0]);
    want_bees.varint(10);
    want_bees.varint(20);
    assert_eq!(
        pinned.added,
        vec![
            (component::BLOCK_ENTITY_DATA, Component::Raw(want_bed.data)),
            (component::ENTITY_DATA, Component::Raw(want_ed.data)),
            (component::BEES, Component::Raw(want_bees.data)),
        ]
    );
    // Back down for the older client, and up again: the same pinned data.
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        Template::write(&pinned, &mut wire);
    }
    let _up = ids::renumbering(old, Way::Up);
    let back = Template::read(&mut Reader::new(&wire.data)).unwrap();
    assert_eq!(back.added, pinned.added);
}

#[test]
fn an_older_servers_predicate_blocks_take_pinned_ids() {
    let old = ServerVersion::V1_21_11.ids().unwrap();
    // can_place_on with bamboo_planks (23 in 1.21.11, 24 pinned) as its only block.
    let mut place = Writer::new();
    place.varint(1); // one predicate
    place.bool(true);
    place.varint(2);
    place.varint(23);
    place.bool(false); // no properties
    place.bool(false); // no NBT
    place.varint(0); // no exact matchers
    place.varint(0); // no partial matchers
    // tool with one rule over the same block.
    let mut tool = Writer::new();
    tool.varint(1);
    tool.varint(2);
    tool.varint(23);
    tool.bool(false); // no speed
    tool.bool(true);
    tool.bool(true); // correct for drops
    tool.f32(1.0);
    tool.varint(1);
    tool.bool(true);
    let mut stack = Stack::new(1, 1);
    stack
        .added
        .push((component::CAN_PLACE_ON, Component::Raw(place.data.clone())));
    stack
        .added
        .push((component::TOOL, Component::Raw(tool.data)));
    let mut wire = Writer::new();
    Template::write(&stack, &mut wire);
    let _up = ids::renumbering(old, Way::Up);
    let read = Template::read(&mut Reader::new(&wire.data)).unwrap();
    let mut want_place = Writer::new();
    want_place.varint(1);
    want_place.bool(true);
    want_place.varint(2);
    want_place.varint(24);
    want_place.bool(false);
    want_place.bool(false);
    want_place.varint(0);
    want_place.varint(0);
    assert_eq!(
        read.added[0],
        (component::CAN_PLACE_ON, Component::Raw(want_place.data))
    );
    let mut want_tool = Writer::new();
    want_tool.varint(1);
    want_tool.varint(2);
    want_tool.varint(24);
    want_tool.bool(false);
    want_tool.bool(true);
    want_tool.bool(true);
    want_tool.f32(1.0);
    want_tool.varint(1);
    want_tool.bool(true);
    assert_eq!(
        read.added[1],
        (component::TOOL, Component::Raw(want_tool.data))
    );
}

#[test]
fn mob_visibility_holders_take_pinned_entity_ids() {
    let old = ServerVersion::V26_2.ids().unwrap();
    let _up = ids::renumbering(old, Way::Up);
    // Holder [zombie 151 in 26.2, 156 pinned] + visibility 0.5.
    let mut stored = Writer::new();
    stored.varint(2);
    stored.varint(151);
    stored.f32(0.5);
    let rewritten =
        match older_layout(component::MOB_VISIBILITY, &mut Reader::new(&stored.data)).unwrap() {
            Older::Rewritten(bytes) => bytes,
            _ => panic!("expected a rewrite"),
        };
    let mut want = Writer::new();
    want.varint(2);
    want.varint(156);
    want.f32(0.5);
    assert_eq!(rewritten, want.data);
    // Tag form passes through.
    let mut tagged = Writer::new();
    tagged.varint(0);
    tagged.string("minecraft:bypasses_armor");
    tagged.f32(0.25);
    let rewritten =
        match older_layout(component::MOB_VISIBILITY, &mut Reader::new(&tagged.data)).unwrap() {
            Older::Rewritten(bytes) => bytes,
            _ => panic!("expected a rewrite"),
        };
    assert_eq!(rewritten, tagged.data);
}

#[test]
fn an_older_servers_partial_matchers_take_pinned_component_ids() {
    let old = ServerVersion::V1_21_11.ids().unwrap();
    // can_place_on with one predicate and three partial matchers: dyed_color
    // (42 in 1.21.11, 48 pinned), a predicate-type entry (0, unchanged), and
    // map_color (43 in 1.21.11, dropped by the pinned version).
    let mut place = Writer::new();
    place.varint(1); // one predicate
    place.bool(false); // no blocks holder set
    place.bool(false); // no properties
    place.bool(false); // no NBT
    place.varint(0); // no exact matchers
    place.varint(3); // three partial matchers
    place.bool(false);
    place.varint(42);
    place.nbt(&Tag::Compound(Default::default()));
    place.bool(true);
    place.varint(0);
    place.nbt(&Tag::Compound(Default::default()));
    place.bool(false);
    place.varint(43);
    place.nbt(&Tag::Compound(Default::default()));
    let mut stack = Stack::new(1, 1);
    stack
        .added
        .push((component::CAN_PLACE_ON, Component::Raw(place.data)));
    let mut wire = Writer::new();
    Template::write(&stack, &mut wire);
    let _up = ids::renumbering(old, Way::Up);
    let read = Template::read(&mut Reader::new(&wire.data)).unwrap();
    let mut want = Writer::new();
    want.varint(1);
    want.bool(false);
    want.bool(false);
    want.bool(false);
    want.varint(0);
    want.varint(2); // the dropped map_color matcher is left out
    want.bool(false);
    want.varint(48);
    want.nbt(&Tag::Compound(Default::default()));
    want.bool(true);
    want.varint(0);
    want.nbt(&Tag::Compound(Default::default()));
    assert_eq!(
        read.added[0],
        (component::CAN_PLACE_ON, Component::Raw(want.data))
    );
}

#[test]
fn stew_effects_written_down_drop_the_pinned_only_effect() {
    let old = ServerVersion::V1_21_8.ids().unwrap();
    let mut stack = Stack::new(1, 1);
    stack.added.push((
        component::SUSPICIOUS_STEW_EFFECTS,
        Component::StewEffects(vec![(5, 100), (39, 200)]),
    ));
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        Template::write(&stack, &mut wire);
    }
    let back = {
        let _up = ids::renumbering(old, Way::Up);
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    assert_eq!(
        back.added,
        vec![(
            component::SUSPICIOUS_STEW_EFFECTS,
            Component::StewEffects(vec![(5, 100)])
        )]
    );
}

#[test]
fn consumable_effects_written_down_drop_the_pinned_only_effect() {
    let old = ServerVersion::V1_21_8.ids().unwrap();
    fn details(w: &mut Writer) {
        w.varint(0);
        w.varint(100);
        w.bool(false);
        w.bool(false);
        w.bool(false);
        w.bool(false);
    }
    fn apply_effects(w: &mut Writer, effects: &[(i32, i32)]) {
        w.varint(0);
        w.varint(effects.len() as i32);
        for &(effect, _) in effects {
            w.varint(effect);
            details(w);
        }
        w.f32(0.5);
    }
    // Consumable: 1s, eat animation (0), sound holder 1 (id 0), particles on,
    // apply [(5), (39)] at 0.5 and remove {39, 5}.
    let mut consumable = Writer::new();
    consumable.f32(1.0);
    consumable.varint(0);
    consumable.bool(true);
    consumable.varint(1);
    consumable.bool(true);
    consumable.varint(2);
    apply_effects(&mut consumable, &[(5, 0), (39, 0)]);
    consumable.varint(1);
    consumable.varint(3);
    consumable.varint(39);
    consumable.varint(5);
    // Death protection: apply [(39)] at 0.5.
    let mut death = Writer::new();
    death.varint(1);
    apply_effects(&mut death, &[(39, 0)]);
    let mut stack = Stack::new(1, 1);
    stack.added = vec![
        (component::CONSUMABLE, Component::Raw(consumable.data)),
        (component::DEATH_PROTECTION, Component::Raw(death.data)),
    ];
    let mut wire = Writer::new();
    {
        let _down = ids::renumbering(old, Way::Down);
        Template::write(&stack, &mut wire);
    }
    let back = {
        let _up = ids::renumbering(old, Way::Up);
        Template::read(&mut Reader::new(&wire.data)).unwrap()
    };
    let mut want_consumable = Writer::new();
    want_consumable.f32(1.0);
    want_consumable.varint(0);
    want_consumable.bool(true);
    want_consumable.varint(1);
    want_consumable.bool(true);
    want_consumable.varint(2);
    apply_effects(&mut want_consumable, &[(5, 0)]);
    want_consumable.varint(1);
    want_consumable.varint(2);
    want_consumable.varint(5);
    let mut want_death = Writer::new();
    want_death.varint(1);
    apply_effects(&mut want_death, &[]);
    assert_eq!(
        back.added,
        vec![
            (component::CONSUMABLE, Component::Raw(want_consumable.data)),
            (component::DEATH_PROTECTION, Component::Raw(want_death.data)),
        ]
    );
}

#[test]
fn an_older_servers_exact_matchers_read_with_pinned_kinds() {
    // Exact list: 1.21.11's dyed_color (42 there, 47 pinned) with its i32
    // colour, then custom_data (0 in both) with an empty NBT; the partial
    // list is empty. Read as pinned kinds, 42 would be the varint-shaped
    // additional_trade_cost and the list would desync.
    let mut bytes = vec![2, 42];
    bytes.extend_from_slice(&0x1122_3344i32.to_be_bytes());
    bytes.extend_from_slice(&[0, 0, 0]);
    let _up = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Up);
    let mut r = Reader::new(&bytes);
    skip::component_matchers(&mut r).unwrap();
    assert_eq!(r.remaining(), 0);
}

#[test]
fn an_item_the_older_side_lacks_goes_as_no_stack_not_as_minus_one() {
    let old = ServerVersion::V1_21_5.ids().unwrap();
    let _down = ids::renumbering(old, Way::Down);
    let missing = (1..3000)
        .find(|&id| ids::item(id) < 0)
        .expect("an item 1.21.5 lacks");
    let hashed = Some(Hashed {
        item: missing,
        count: 1,
        added: Vec::new(),
        removed: Vec::new(),
    });
    let mut w = Writer::new();
    HashedSlot::write(&hashed, &mut w);
    assert_eq!(w.data, [0]);
}

/// Before 26.3 teleport_randomly has no directional_particles flag: a consumable written for an older
/// client loses the last byte of that effect (1.21.8 read a float and then a stray bool and kicked).
#[test]
fn teleport_randomly_has_no_flag_for_older_clients() {
    // consumeSeconds 1.0, animation EAT, sound present as holder 0, particles, one effect:
    // teleport_randomly 16.0, flag true.
    let pinned: [u8; 15] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0, 1];
    let written = |version: Option<ServerVersion>| {
        let _down = version.map(|v| ids::renumbering(v.ids().unwrap(), Way::Down));
        let mut w = Writer::new();
        Component::Raw(pinned.to_vec()).write(component::CONSUMABLE, &mut w);
        w.data
    };
    assert_eq!(written(None), pinned);
    let older: [u8; 13] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0];
    assert_eq!(written(Some(ServerVersion::V1_21_8)), older);
    assert_eq!(written(Some(ServerVersion::V26_2)), older);
}
/// A death protection carries the same effect list: written for an older client it loses the teleport flag,
/// and read from an older client the flag comes back.
#[test]
fn a_death_protection_converts_its_teleport_flag_like_a_consumable() {
    // Two effects: teleport_randomly 16.0 with the flag, then clear_all_effects.
    let pinned: [u8; 8] = [2, 3, 0x41, 0x80, 0, 0, 1, 2];
    let older: [u8; 7] = [2, 3, 0x41, 0x80, 0, 0, 2];
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
        Component::Raw(pinned.to_vec()).write(component::DEATH_PROTECTION, &mut w);
    }
    assert_eq!(w.data, older);
    let _up = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Up);
    let mut r = Reader::new(&older);
    let read = Component::read(component::DEATH_PROTECTION, &mut r).unwrap();
    assert_eq!(r.remaining(), 0);
    assert!(matches!(read, Component::Raw(b) if b == pinned));
}
/// An older client writes teleport_randomly without the flag: reading its slot adds the flag (true).
#[test]
fn teleport_randomly_from_an_older_client_gets_the_flag() {
    let older: [u8; 13] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0];
    let pinned: [u8; 15] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0, 1];
    for version in [ServerVersion::V1_21_8, ServerVersion::V26_2] {
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        let mut r = Reader::new(&older);
        let read = Component::read(component::CONSUMABLE, &mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        assert!(matches!(read, Component::Raw(b) if b == pinned));
    }
}

#[test]
fn stacks_the_older_side_lacks_are_left_out_of_a_crossbow() {
    let _down = ids::renumbering(ServerVersion::V26_1.ids().unwrap(), Way::Down);
    // Pinned 38 is sulfur, which 26.1 has no id for; pinned 1 is stone, which it has as 1.
    let stacks = Component::Stacks(vec![Stack::new(38, 1), Stack::new(1, 2)]);
    let mut w = Writer::new();
    stacks.write(component::CHARGED_PROJECTILES, &mut w);
    // The count of the stacks left, then stone as an ItemStackTemplate: item, count, no components.
    assert_eq!(w.data, [1, 1, 2, 0, 0]);
}
