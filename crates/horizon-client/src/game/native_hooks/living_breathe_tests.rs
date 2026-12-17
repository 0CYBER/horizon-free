#[cfg(test)]
mod tests {
    use crate::game::api_values::TryIntoApi;
    use horizon_client::{advancements as adv, chunk::Chunk, items::ItemStack, mobs::Mob};
    use horizon_core::{geometry::Vec3, nbt::Tag};
    use mod_api::{
        CriterionContext, CriterionTest, CriterionTestError, EquipmentSlot, Hooks, Identifier,
        ItemPlace, LivingBreatheEvent, ModEntry, ServerHost,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct AlwaysPass;
    impl CriterionTest for AlwaysPass {
        fn test(&self, _: &dyn CriterionContext) -> Result<bool, CriterionTestError> {
            Ok(true)
        }
    }

    struct BreatheMod {
        target_id: u32,
        edit_slot: EquipmentSlot,
        mutate_air: Option<i32>,
        trigger: Option<Identifier>,
        seen: Arc<Mutex<Vec<(Option<i32>, Option<i32>, bool)>>>,
        answer_refill: i32,
    }

    #[mod_api::__subscriptions]
    impl Hooks for BreatheMod {
        fn living_breathe(&self, host: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
            if event.entity.id() != self.target_id {
                return;
            }
            let entity = event.entity.entity();
            let air = entity.air_supply(host);
            let max_air = entity.max_air_supply(host);
            let place = if let Some(player) = host
                .players()
                .acting_player()
                .filter(|p| p.entity().id() == self.target_id)
            {
                let slot = match self.edit_slot {
                    EquipmentSlot::Feet => 100,
                    EquipmentSlot::Legs => 101,
                    EquipmentSlot::Chest => 102,
                    EquipmentSlot::Head => 103,
                    EquipmentSlot::OffHand => -106,
                    other => panic!("unsupported player equipment slot {other:?}"),
                };
                ItemPlace::PlayerSlot {
                    player: player.uuid(),
                    slot,
                }
            } else {
                ItemPlace::Equipment {
                    entity: self.target_id,
                    slot: self.edit_slot,
                }
            };
            let mut named = ItemStack::new("minecraft:diamond_helmet", 1);
            named.data_mut().custom_name = Some(Tag::String("breathe-edited".into()));
            let source = named.try_into_api().unwrap();
            let edited = mod_api::run_transaction(host, |host, tx| {
                Ok::<bool, ()>(place.edit(host, tx, |stack| {
                    stack.copy_component_from(&source, "minecraft:custom_name");
                }))
            })
            .unwrap_or(false);
            if let Some(trigger) = &self.trigger
                && let Some(player) = host.players().acting_player()
            {
                let _ = player.trigger_criterion(host, trigger, Arc::new(AlwaysPass));
            }
            if let Some(new_air) = self.mutate_air {
                assert!(entity.set_air_supply(host, new_air));
            }
            self.seen.lock().unwrap().push((air, max_air, edited));
            event.can_breathe = true;
            event.refill = self.answer_refill;
        }
    }

    fn spawn_helmeted_zombie(game: &mut crate::game::Game<'_>, id: u32, air: i32) {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .cloned()
            .expect("zombie mob type");
        let mut mob = Mob::new(id, kind, Vec3::new(4.5, 64.0, 4.5), 0.0);
        mob.first_tick = false;
        mob.air = air;
        assert!(mob.set_equipment_stack(
            EquipmentSlot::Head as usize,
            Some(ItemStack::new("minecraft:diamond_helmet", 1)),
        ));
        game.mobs.push(mob);
    }

    #[test]
    #[ignore = "daily"]
    fn breathing_overrides_species_air_and_resumes_fox_consumption() {
        struct Breathe;
        #[mod_api::__subscriptions]
        impl Hooks for Breathe {
            fn living_breathe(&self, host: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
                let entity = event.entity.entity();
                match entity.id() {
                    31..=33 => {
                        // Cod, axolotl and nautilus are dry. Let them breathe instead.
                        assert!(!event.can_breathe);
                        assert_eq!(event.consume, 1);
                        let max = if entity.id() == 32 { 6000 } else { 300 };
                        assert_eq!(event.refill, max);
                        assert_eq!(entity.max_air_supply(host), Some(max));
                        event.can_breathe = true;
                    }
                    34 | 35 => {
                        event.can_breathe = false;
                        event.consume = 2;
                    }
                    36 => event.refill = 7,
                    _ => {}
                }
            }
        }
        let mods = vec![ModEntry::new("breathe-species", Box::new(Breathe))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for (id, name) in [
                    (31, "minecraft:cod"),
                    (32, "minecraft:axolotl"),
                    (33, "minecraft:nautilus"),
                    (34, "minecraft:salmon"),
                    (35, "minecraft:dolphin"),
                    (36, "minecraft:fox"),
                ] {
                    let x = 2 * (id - 30);
                    game.world.set(x, 63, 4, stone).unwrap();
                    let kind = game.res.mob_types().get(name).unwrap().clone();
                    let pos = Vec3::new(f64::from(x) + 0.5, 64.0, 4.5);
                    let mut mob = Mob::new(id as u32, kind, pos, 0.0);
                    mob.persistent = true;
                    mob.air = -18;
                    if id == 36 {
                        mob.air = 100;
                        mob.on_ground = true;
                        mob.extra.ints[1] = 600;
                        mob.extra
                            .set_main_hand_stack(Some(ItemStack::new("minecraft:apple", 2)));
                    }
                    game.mobs.push(mob);
                }
                game.tick_creature_entities().unwrap();
                let mob = |id| game.mobs.iter().find(|m| m.id == id).unwrap();
                assert_eq!((mob(31).air, mob(32).air, mob(33).air), (300, 6000, 300));
                assert_eq!((mob(34).air, mob(35).air), (0, 0));
                assert_eq!((mob(36).age, mob(36).air), (1, 107));
                assert_eq!(mob(36).extra.main_hand_stack().unwrap().count, 1);
            });
        });
    }

    fn helmet_custom_name(stack: Option<&ItemStack>) -> Option<String> {
        stack
            .and_then(|s| s.data())
            .and_then(|d| d.custom_name.as_ref())
            .and_then(|t| match t {
                Tag::String(s) => s.to_string().ok(),
                _ => None,
            })
    }

    #[test]
    #[ignore = "daily"]
    fn mob_breathing_commits_answer_and_equipment_edit() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "breathe-mob-commit",
            Box::new(BreatheMod {
                target_id: 9201,
                edit_slot: EquipmentSlot::Head,
                mutate_air: None,
                trigger: None,
                seen: Arc::clone(&seen),
                answer_refill: 25,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                spawn_helmeted_zombie(game, 9201, 100);
                game.tick_creatures().unwrap();
                assert_eq!(*seen.lock().unwrap(), vec![(Some(100), Some(300), true)]);
                let mob = game.mobs.iter().find(|m| m.id == 9201).unwrap();
                assert_eq!(mob.air, 125);
                let worn =
                    horizon_client::mobs::finalize::item_stack(mob, EquipmentSlot::Head as usize);
                assert_eq!(
                    helmet_custom_name(worn.as_ref()).as_deref(),
                    Some("breathe-edited")
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_breathing_refuses_apply_and_rolls_back_when_air_changes() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "breathe-mob-rollback",
            Box::new(BreatheMod {
                target_id: 9202,
                edit_slot: EquipmentSlot::Head,
                mutate_air: Some(77),
                trigger: None,
                seen: Arc::clone(&seen),
                answer_refill: 25,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                spawn_helmeted_zombie(game, 9202, 100);
                game.tick_creatures().unwrap();
                assert_eq!(*seen.lock().unwrap(), vec![(Some(100), Some(300), true)]);
                let mob = game.mobs.iter().find(|m| m.id == 9202).unwrap();
                assert_eq!(
                    mob.air, 77,
                    "refused update must leave air as the listener set it"
                );
                let worn =
                    horizon_client::mobs::finalize::item_stack(mob, EquipmentSlot::Head as usize);
                assert_eq!(
                    helmet_custom_name(worn.as_ref()),
                    None,
                    "transactional equipment edit must roll back on refused apply"
                );
            });
        });
    }

    fn setup_guest_with_helmet_and_advancement(
        game: &mut crate::game::Game<'_>,
        air: i32,
        trigger: &str,
    ) -> (u32, u32) {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut tree = adv::Tree::default();
        let index = tree.list.len();
        let id = "breathe_test:air".to_owned();
        tree.by_id.insert(id.clone(), index);
        tree.by_trigger
            .entry(trigger.to_owned())
            .or_default()
            .push((index, 0));
        tree.list.push(adv::Advancement {
            id,
            parent: None,
            display: None,
            criteria: vec![adv::Criterion {
                name: "breathed".into(),
                trigger: trigger.to_owned(),
                conditions: serde_json::json!({}).into(),
            }],
            requirements: vec![vec!["breathed".into()]],
            rewards: Default::default(),
        });
        game.adv.tree = Arc::new(tree);
        let conn = game
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guests.iter().next().map(|g| g.conn))
            .expect("guest connection");
        let entity_id = game
            .as_guest(conn, |g| {
                g.armor[0] = Some(ItemStack::new("minecraft:diamond_helmet", 1));
                let p = g.player.as_mut().expect("guest player");
                p.air = air;
                p.entity_id as u32
            })
            .expect("guest turn");
        (conn, entity_id)
    }

    #[test]
    #[ignore = "daily"]
    fn guest_breathing_commits_answer_edit_and_criterion() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let trigger = Identifier::parse("breathe_test:took_breath").unwrap();
        let target = Arc::new(AtomicUsize::new(0));
        struct DynamicGuestMod {
            target: Arc<AtomicUsize>,
            trigger: Identifier,
            mutate_air: Option<i32>,
            seen: Arc<Mutex<Vec<(Option<i32>, Option<i32>, bool)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for DynamicGuestMod {
            fn living_breathe(&self, host: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
                let target_id = self.target.load(Ordering::SeqCst) as u32;
                if target_id == 0 || event.entity.id() != target_id {
                    return;
                }
                let inner = BreatheMod {
                    target_id,
                    edit_slot: EquipmentSlot::Head,
                    mutate_air: self.mutate_air,
                    trigger: Some(self.trigger.clone()),
                    seen: Arc::clone(&self.seen),
                    answer_refill: 20,
                };
                inner.living_breathe(host, event);
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new(
            "breathe-guest-commit",
            Box::new(DynamicGuestMod {
                target: Arc::clone(&target),
                trigger,
                mutate_air: None,
                seen: Arc::clone(&seen),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let (conn, entity_id) =
                    setup_guest_with_helmet_and_advancement(game, 120, "breathe_test:took_breath");
                target.store(entity_id as usize, Ordering::SeqCst);
                game.tick_guests();
                assert_eq!(*seen.lock().unwrap(), vec![(Some(120), Some(300), true)]);
                game.as_guest(conn, |g| {
                    assert_eq!(g.player.as_ref().unwrap().air, 140);
                    assert_eq!(
                        helmet_custom_name(g.armor[0].as_ref()).as_deref(),
                        Some("breathe-edited")
                    );
                    let idx = g.adv.tree.by_id["breathe_test:air"];
                    assert!(
                        g.adv.progress.done(&g.adv.tree.list[idx]),
                        "criterion should be granted"
                    );
                })
                .expect("guest turn after accepted breathing update");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_breathing_refuses_apply_rolls_back_edit_and_keeps_criterion() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let trigger = Identifier::parse("breathe_test:took_breath").unwrap();
        let target = Arc::new(AtomicUsize::new(0));
        struct DynamicGuestMod {
            target: Arc<AtomicUsize>,
            trigger: Identifier,
            seen: Arc<Mutex<Vec<(Option<i32>, Option<i32>, bool)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for DynamicGuestMod {
            fn living_breathe(&self, host: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
                let target_id = self.target.load(Ordering::SeqCst) as u32;
                if target_id == 0 || event.entity.id() != target_id {
                    return;
                }
                let inner = BreatheMod {
                    target_id,
                    edit_slot: EquipmentSlot::Head,
                    mutate_air: Some(55),
                    trigger: Some(self.trigger.clone()),
                    seen: Arc::clone(&self.seen),
                    answer_refill: 20,
                };
                inner.living_breathe(host, event);
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new(
            "breathe-guest-rollback",
            Box::new(DynamicGuestMod {
                target: Arc::clone(&target),
                trigger,
                seen: Arc::clone(&seen),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let (conn, entity_id) =
                    setup_guest_with_helmet_and_advancement(game, 120, "breathe_test:took_breath");
                target.store(entity_id as usize, Ordering::SeqCst);
                game.tick_guests();
                assert_eq!(*seen.lock().unwrap(), vec![(Some(120), Some(300), true)]);
                game.as_guest(conn, |g| {
                    assert_eq!(
                        g.player.as_ref().unwrap().air,
                        55,
                        "refused update must leave air as the listener set it"
                    );
                    assert_eq!(
                        helmet_custom_name(g.armor[0].as_ref()),
                        None,
                        "equipment edit must roll back on refused apply"
                    );
                    let idx = g.adv.tree.by_id["breathe_test:air"];
                    assert!(
                        g.adv.progress.done(&g.adv.tree.list[idx]),
                        "criterion is immediate by design and stays granted"
                    );
                })
                .expect("guest turn after refused breathing update");
            });
        });
    }

    #[derive(Debug)]
    struct BreathePanicToken(u64);

    struct PanicBreatheMod {
        target_id: u32,
        armed: AtomicBool,
        calls: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for PanicBreatheMod {
        fn living_breathe(&self, _: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
            if event.entity.id() != self.target_id {
                return;
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.armed.swap(false, Ordering::SeqCst) {
                std::panic::resume_unwind(Box::new(BreathePanicToken(0xB4EA7E)));
            }
            event.can_breathe = true;
            event.refill = 10;
        }
    }

    #[test]
    #[ignore = "daily"]
    fn mob_breathing_panic_keeps_payload_leaves_air_and_retries_next_tick() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "breathe-mob-panic",
            Box::new(PanicBreatheMod {
                target_id: 9203,
                armed: AtomicBool::new(true),
                calls: Arc::clone(&calls),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                use horizon_core::random::RandomSource;
                use horizon_mod_runtime::attachments::Holder;
                spawn_helmeted_zombie(game, 9202, 120);
                spawn_helmeted_zombie(game, 9203, 150);
                game.mobs[0].position.x = 1.5;
                game.mobs[0].no_ai = true;
                game.mobs[1].no_ai = true;
                game.world.attachment_syncs.insert(Holder::Level);
                game.world.path_writes = Some(Vec::new());
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                game.world.set(8, 63, 4, stone).unwrap();
                let writes = game.world.path_writes.clone();
                let rows = game.mobs.iter().map(|m| (m.id, m.join)).collect::<Vec<_>>();
                let draw = game.world.random.clone().next_long();
                let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = game.tick_creature_entities();
                }))
                .expect_err("panicking listener must unwind with its payload");
                let token = payload
                    .downcast_ref::<BreathePanicToken>()
                    .expect("typed panic payload must be preserved");
                assert_eq!(token.0, 0xB4EA7E);
                assert_eq!(
                    game.mobs.iter().map(|m| (m.id, m.join)).collect::<Vec<_>>(),
                    rows
                );
                assert_eq!(game.mobs[0].air, 124, "earlier mob progress was lost");
                assert!(game.world.attachment_syncs.contains(&Holder::Level));
                assert_eq!(game.world.path_writes, writes);
                assert_eq!(game.world.random.clone().next_long(), draw);
                assert!(game.entity(9202).is_some() && game.entity(9203).is_some());
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert_eq!(
                    game.mobs.iter().find(|m| m.id == 9203).unwrap().air,
                    150,
                    "interrupted tick must leave air unchanged"
                );
                // Next tick asks the listener again and applies its answer.
                game.tick_creatures().unwrap();
                assert_eq!(calls.load(Ordering::SeqCst), 2);
                assert_eq!(game.mobs.iter().find(|m| m.id == 9203).unwrap().air, 160);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_breathing_panic_restores_early_events_and_retries_next_tick() {
        let calls = Arc::new(AtomicUsize::new(0));
        let target = Arc::new(AtomicUsize::new(0));
        struct DynamicPanicGuestMod {
            target: Arc<AtomicUsize>,
            armed: AtomicBool,
            calls: Arc<AtomicUsize>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for DynamicPanicGuestMod {
            fn living_breathe(&self, _: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
                let target_id = self.target.load(Ordering::SeqCst) as u32;
                if target_id == 0 || event.entity.id() != target_id {
                    return;
                }
                self.calls.fetch_add(1, Ordering::SeqCst);
                if self.armed.swap(false, Ordering::SeqCst) {
                    std::panic::resume_unwind(Box::new(BreathePanicToken(0xB4EA7F)));
                }
                event.can_breathe = true;
                event.refill = 10;
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new(
            "breathe-guest-panic",
            Box::new(DynamicPanicGuestMod {
                target: Arc::clone(&target),
                armed: AtomicBool::new(true),
                calls: Arc::clone(&calls),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let (tx, rx) = std::sync::mpsc::channel();
                let conn = {
                    let host = game.lan.as_mut().expect("lan host");
                    let conn = host.hub.guests[0].conn;
                    host.hub.guests.update(0, |g| {
                        g.sender = horizon_client::lan::PlayerSender::new(tx, Arc::default());
                        g.loaded = true;
                        g.loading = false;
                        g.load_timeout = 0;
                    });
                    conn
                };
                let (entity_id, initial_health) = game
                    .as_guest(conn, |g| {
                        let p = g.player.as_mut().expect("guest player");
                        p.invulnerable = false;
                        p.health.invulnerable_time = 0;
                        p.air = 120;
                        p.fire_ticks = 20;
                        (p.entity_id as u32, p.health.health())
                    })
                    .expect("guest setup turn");
                target.store(entity_id as usize, Ordering::SeqCst);
                let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.tick_guests();
                }))
                .expect_err("panicking guest breathing listener must unwind with its payload");
                let token = payload
                    .downcast_ref::<BreathePanicToken>()
                    .expect("typed panic payload must be preserved");
                assert_eq!(token.0, 0xB4EA7F);
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                let mut saw_damage_broadcast = false;
                for sent in rx.try_iter() {
                    let bodies = match sent {
                        horizon_client::lan::Out::Packet(body) => vec![body.to_vec()],
                        horizon_client::lan::Out::Packets(bodies) => {
                            bodies.iter().map(|b| b.to_vec()).collect()
                        }
                        horizon_client::lan::Out::Disconnect(_) => Vec::new(),
                    };
                    for body in bodies {
                        let mut r = horizon_protocol::buf::Reader::new(&body);
                        if r.varint().ok()
                            == Some(horizon_protocol::ids::play::clientbound::DAMAGE_EVENT)
                            && r.varint().ok() == Some(entity_id as i32)
                        {
                            saw_damage_broadcast = true;
                        }
                    }
                }
                assert!(
                    saw_damage_broadcast,
                    "pre-hook fire damage broadcast must survive guest breathing panic"
                );
                game.as_guest(conn, |g| {
                    let p = g.player.as_ref().expect("guest player");
                    assert!(
                        p.health.health() < initial_health,
                        "pre-hook fire damage must remain applied"
                    );
                    assert_eq!(p.air, 120, "interrupted tick must leave guest air unchanged");
                })
                .expect("guest inspection turn after panic");
                // Next tick asks the listener again and applies its answer.
                game.tick_guests();
                assert_eq!(calls.load(Ordering::SeqCst), 2);
                game.as_guest(conn, |g| {
                    assert_eq!(g.player.as_ref().unwrap().air, 130);
                })
                .expect("guest inspection turn after retry");
            });
        });
    }
}
