//! Concrete authoring extracted verbatim from the vocabulary layer.

/// Fixtures that tests of other crates use to install Parts.
#[cfg(any(test, feature = "testing"))]
pub mod tests {
    #[cfg(test)]
    use crate::testing::{FakeBattery, FakeHost};
    #[cfg(test)]
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    #[cfg(test)]
    /// What the batteries at `at` hold.
    pub(crate) fn energy(host: &FakeHost, at: &[[i32; 3]]) -> Vec<u32> {
        let held = |pos| host.level.block_entity_at(pos)?.energy.as_ref();
        at.iter().map(|&pos| held(pos).unwrap().amount).collect()
    }

    #[cfg(test)]
    /// Puts a battery of capacity 1000 at `pos`, as the game answers it, holding `amount`, of
    /// which one insert moves at most `limit`.
    pub(crate) fn battery(host: &mut FakeHost, pos: [i32; 3], amount: u32, limit: u32) {
        host.level.block_entity(pos).energy = Some({
            let mut value: FakeBattery = FakeBattery::new(amount, 1000);
            value.max_insert = limit;
            value
        });
    }

    use crate::parts::tests::*;
    use crate::*;

    /// A mod's battery: the game's at its position, misanswering by 100 as `lie` says.
    pub(crate) struct ModBattery {
        pub(crate) at: BlockSide,
        pub(crate) lie: Lie,
    }
    impl EnergyHandler for ModBattery {
        fn amount(&self, host: &mut dyn ServerHost) -> u32 {
            crate::backend_of(host)
                .and_then(|backend| backend.energy_amount(self.at))
                .unwrap_or(0)
        }
        fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
            crate::backend_of(host).map_or(0, |backend| backend.energy_capacity(self.at))
        }
        fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
            let went = crate::backend_mut_of(host)
                .map_or(0, |backend| backend.energy_insert(self.at, amount, tx));
            match self.lie {
                Lie::TakesMore => went + 100,
                Lie::GivesMore => went,
            }
        }
        fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
            let more = match self.lie {
                Lie::GivesMore => 100,
                Lie::TakesMore => 0,
            };
            crate::backend_mut_of(host).map_or(0, |backend| {
                backend.energy_extract(self.at, amount + more, tx)
            })
        }
    }

    #[test]
    pub(crate) fn an_energy_move_takes_what_the_targets_room_and_limit_let_in_and_loses_none() {
        game_thread();
        let mut world = FakeHost::new();
        battery(&mut world, SOURCE, 900, 1000);
        battery(&mut world, TANK, 700, 1000);
        battery(&mut world, OTHER, 0, 250);
        let mut moved = |from, to, max| {
            let host: &mut dyn ServerHost = &mut world;
            let source = here().capability(host, &ENERGY, from, None).unwrap();
            let target = here().capability(host, &ENERGY, to, None).unwrap();
            host.transaction(|host, tx| move_energy(host, &source, &target, max, tx))
        };
        // The target's room, then its limit per insert, each by a move tried again with what
        // it took; and no more than the source holds.
        assert_eq!(moved(SOURCE, TANK, 1000), Ok(300));
        assert_eq!(moved(SOURCE, OTHER, 1000), Ok(250));
        assert_eq!(moved(OTHER, SOURCE, 1000), Ok(250));
        assert_eq!(energy(&world, &[SOURCE, TANK, OTHER]), [600, 1000, 0]);
    }

    #[test]
    pub(crate) fn a_battery_answering_more_than_it_was_asked_aborts_the_whole_move_and_loses_no_energy()
     {
        game_thread();
        for (liar, at) in [
            ("test:battery_gives_more", SOURCE),
            ("test:battery_takes_more", TANK),
        ] {
            let mut world = FakeHost::new();
            battery(&mut world, SOURCE, 500, 1000);
            battery(&mut world, OTHER, 500, 1000);
            battery(&mut world, TANK, 0, 1000);
            world.level.block_entity(at).of_type(liar);
            let host: &mut dyn ServerHost = &mut world;
            let ends = |host: &mut dyn ServerHost, pos| here().capability(host, &ENERGY, pos, None);
            let (source, other, tank) = (
                ends(host, SOURCE).unwrap(),
                ends(host, OTHER).unwrap(),
                ends(host, TANK).unwrap(),
            );
            // Two moves into the battery at `TANK` in one transaction, the second from the
            // source: a move through the liar fails, and its error aborts the transaction.
            let moved = host.transaction(|host, tx| {
                let first = move_energy(host, &other, &tank, 200, tx)?;
                let second = move_energy(host, &source, &tank, 200, tx)?;
                Ok(first + second)
            });
            let owner = "doubler".to_owned();
            assert_eq!(
                moved,
                Err(mod_vocab::__private::parts_installation::overanswered(
                    owner
                )),
                "{liar}"
            );
            assert_eq!(
                energy(&world, &[SOURCE, OTHER, TANK]),
                [500, 500, 0],
                "{liar}"
            );
        }
    }

    #[cfg(test)]
    /// Past what a 32-bit handler reports.
    const PAST_U32: u64 = u32::MAX as u64 + 5;

    #[cfg(test)]
    /// A mod's 64-bit battery, what it holds kept in `.0`, shared with the test.
    struct LongBattery(Arc<AtomicU64>);
    #[cfg(test)]
    impl LongEnergyHandler for LongBattery {
        fn amount(&self, _: &mut dyn ServerHost) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
        fn capacity(&self, _: &mut dyn ServerHost) -> u64 {
            u64::MAX
        }
        fn insert(&self, host: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
            let went = amount.min(u64::MAX - self.amount(host));
            self.0.fetch_add(went, Ordering::Relaxed);
            went
        }
        fn extract(&self, host: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
            let came = amount.min(self.amount(host));
            self.0.fetch_sub(came, Ordering::Relaxed);
            came
        }
    }

    #[cfg(test)]
    /// Answers only the 64-bit energy keys, with a [`LongBattery`] holding what `.0` does, for
    /// the `test:long_battery` block entity type, the `test:item` item and the `test:robot`
    /// entity type; answers both block keys for the `test:both_battery` type, `ENERGY` with an
    /// empty handler; and answers only `ENTITY_ENERGY` for pigs, from every side but below, with
    /// an empty handler. Every provider is asked after the game but one: `ENERGY` for the
    /// `test:overridden_battery` type, with an empty handler, ahead of it.
    struct LongEnergy(Arc<AtomicU64>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl Hooks for LongEnergy {
        fn register(&self, r: &mut dyn Registrar, _: &crate::RegistrationContext) {
            let long_battery = r.block_entity_type_key("test:long_battery");
            let both = r.block_entity_type_key("test:both_battery");
            for kind in [&long_battery, &both] {
                let held = Arc::clone(&self.0);
                r.block_entity_capability(&ENERGY_LONG, kind, move |_, _, _, offer| {
                    let held = Arc::clone(&held);
                    offer.offer(move |_, _| Box::new(LongBattery(held)));
                });
            }
            r.block_entity_capability(&ENERGY, &both, |_, _, _, offer| {
                offer.offer(|_, _| Box::new(EmptyEnergyHandler));
            });
            let overridden = r.block_entity_type_key("test:overridden_battery");
            r.block_entity_capability_before_game(&ENERGY, &overridden, |_, _, _, offer| {
                offer.offer(|_, _| Box::new(EmptyEnergyHandler));
            });
            let held = Arc::clone(&self.0);
            r.item_capability(&ITEM_ENERGY_LONG, "test:item", move |_, _| {
                Some(Box::new(LongBattery(Arc::clone(&held))))
            });
            let held = Arc::clone(&self.0);
            r.entity_capability(&ENTITY_ENERGY_LONG, "test:robot", move |_, _, _| {
                Some(Box::new(LongBattery(Arc::clone(&held))))
            });
            r.entity_capability(&ENTITY_ENERGY, "minecraft:pig", |_, _, side| {
                (side != Some(Direction::Down)).then(|| Box::new(EmptyEnergyHandler) as _)
            });
        }
    }

    #[cfg(test)]
    /// [`LongEnergy`] alone, as mod `long`, on a thread that runs a game: what its batteries
    /// hold, starting at `held`.
    fn long_energy(held: u64) -> Arc<AtomicU64> {
        let held = Arc::new(AtomicU64::new(held));
        let mods: crate::Mods = vec![ModEntry::new(
            "long",
            Box::new(LongEnergy(Arc::clone(&held))),
        )]
        .into();
        crate::__private::install(mods.clone());
        crate::parts::install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false).unwrap();
        crate::__private::mark_game_thread();
        held
    }

    #[test]
    pub(crate) fn energy_reads_a_64_bit_battery_clamped_and_moves_out_of_it_into_a_32_bit_one() {
        let held = long_energy(PAST_U32);
        let mut world = FakeHost::new();
        world
            .level
            .block_entity(SOURCE)
            .of_type("test:long_battery");
        battery(&mut world, TANK, 0, 1000);
        let host: &mut dyn ServerHost = &mut world;
        // No provider answers ENERGY there: the 64-bit battery's ENERGY_LONG does, clamped.
        let source = here().capability(host, &ENERGY, SOURCE, None).unwrap();
        assert_eq!(
            (source.owner(), source.amount(host), source.capacity(host)),
            ("long".to_owned(), u32::MAX, u32::MAX)
        );
        let tank = here().capability(host, &ENERGY, TANK, None).unwrap();
        let moved = host.transaction(|host, tx| move_energy(host, &source, &tank, 300, tx));
        assert_eq!(moved, Ok(300));
        assert_eq!(held.load(Ordering::Relaxed), PAST_U32 - 300);
        assert_eq!(energy(&world, &[TANK]), [300]);
    }

    #[test]
    pub(crate) fn energy_long_reads_the_games_32_bit_battery_widened() {
        game_thread();
        let mut world = FakeHost::new();
        battery(&mut world, TANK, 700, 1000);
        let host: &mut dyn ServerHost = &mut world;
        let tank = here().capability(host, &ENERGY_LONG, TANK, None).unwrap();
        assert_eq!(
            (tank.owner(), tank.amount(host), tank.capacity(host)),
            ("the game".to_owned(), 700, 1000)
        );
        // Asked past `u32::MAX`, the battery is asked for `u32::MAX` and takes its room.
        let went = host.transaction(|host, tx| Ok::<_, ()>(tank.insert(host, tx, PAST_U32)));
        assert_eq!(went, Ok(300));
        assert_eq!(energy(&world, &[TANK]), [1000]);
    }

    #[test]
    pub(crate) fn energy_long_widens_a_providers_override_of_the_games_buffer() {
        long_energy(0);
        let mut world = FakeHost::new();
        battery(&mut world, SOURCE, 700, 1000);
        world
            .level
            .block_entity(SOURCE)
            .of_type("test:overridden_battery");
        let host: &mut dyn ServerHost = &mut world;
        // ENERGY_LONG has no game provider of its own: it widens ENERGY's whole answer, here the
        // provider asked ahead of the game's buffer.
        let found = here().capability(host, &ENERGY_LONG, SOURCE, None).unwrap();
        assert_eq!(
            (found.owner(), found.capacity(host)),
            ("long".to_owned(), 0)
        );
    }

    #[test]
    pub(crate) fn a_provider_of_the_asked_energy_key_answers_ahead_of_its_twins_bridge() {
        long_energy(PAST_U32);
        let mut world = FakeHost::new();
        world
            .level
            .block_entity(SOURCE)
            .of_type("test:both_battery");
        let host: &mut dyn ServerHost = &mut world;
        // Each key's own provider is asked after the game, and still ahead of the bridge.
        let narrow = here().capability(host, &ENERGY, SOURCE, None).unwrap();
        assert_eq!((narrow.amount(host), narrow.capacity(host)), (0, 0));
        let wide = here().capability(host, &ENERGY_LONG, SOURCE, None).unwrap();
        assert_eq!(wide.amount(host), PAST_U32);
    }

    #[test]
    pub(crate) fn neither_energy_key_answers_where_no_provider_and_no_buffer_does() {
        long_energy(PAST_U32);
        let host: &mut dyn ServerHost = &mut FakeHost::new();
        assert!(here().capability(host, &ENERGY, OTHER, None).is_none());
        assert!(here().capability(host, &ENERGY_LONG, OTHER, None).is_none());
    }

    #[test]
    pub(crate) fn an_items_energy_reads_its_64_bit_handler_clamped() {
        long_energy(PAST_U32);
        let host: &mut dyn ServerHost = &mut HeldItem(stack("test:item", 1, 0));
        let found = HAND.capability(host, &ITEM_ENERGY).unwrap();
        assert_eq!(
            (found.owner(), found.amount(host)),
            ("long".to_owned(), u32::MAX)
        );
    }

    #[test]
    pub(crate) fn an_items_energy_long_reads_its_32_bit_handler_widened() {
        game_thread();
        // The doubler's cell answers only ITEM_ENERGY.
        let host: &mut dyn ServerHost = &mut HeldItem(stack("test:cell", 1, 600));
        let found = HAND.capability(host, &ITEM_ENERGY_LONG).unwrap();
        assert_eq!(
            (found.owner(), found.amount(host), found.capacity(host)),
            ("doubler".to_owned(), 600, 1000)
        );
    }

    #[test]
    pub(crate) fn an_entitys_energy_reads_its_64_bit_handler_clamped() {
        long_energy(PAST_U32);
        let host: &mut dyn ServerHost = &mut player_world(None);
        let robot = EntityRef::new(WorldEpoch::new(1), 3);
        let found = robot.capability(host, &ENTITY_ENERGY, None).unwrap();
        assert_eq!(
            (found.owner(), found.amount(host)),
            ("long".to_owned(), u32::MAX)
        );
    }

    #[test]
    pub(crate) fn an_entitys_energy_long_reads_its_32_bit_handler_from_the_side_asked() {
        long_energy(PAST_U32);
        let host: &mut dyn ServerHost = &mut player_world(None);
        let pig = EntityRef::new(WorldEpoch::new(1), 2);
        let found = pig.capability(host, &ENTITY_ENERGY_LONG, Some(Direction::Up));
        assert_eq!(found.map(|found| found.owner()), Some("long".to_owned()));
        let below = pig.capability(host, &ENTITY_ENERGY_LONG, Some(Direction::Down));
        assert!(below.is_none());
    }
}
