use super::{Arg, Context, Game, R, Text, err};
use horizon_client::{
    command::{Dispatcher, args::ArgType},
    lan::provenance::ProvenanceRequester,
};
use horizon_core::provenance::{Actor, Location, MintSource, Minted, Query, StackId};

pub(in crate::game) fn register(tree: &mut Dispatcher, level: u8, quarantine: bool) {
    // The dedicated hub attaches after resource loading builds the parser.
    // Give this root the same definition at startup and on command reload.
    if let Some(root) = tree.find("antidupe") {
        let has = |command| {
            tree.nodes[root]
                .children
                .iter()
                .any(|&child| tree.nodes[child].command == Some(command))
        };
        if has("antidupe.status") && tree.nodes[root].children.iter().any(|&child| {
            matches!(&tree.nodes[child].kind, horizon_client::command::NodeKind::Literal(name) if name == "quarantine")
        }) == quarantine {
            return;
        }
        tree.nodes[0].children.retain(|&child| child != root);
    }
    let root = tree.literal(0, "antidupe");
    tree.requires(root, level.max(1));
    let status = tree.literal(root, "status");
    tree.executes(status, "antidupe.status");
    for (name, handler) in [
        ("trace", "antidupe.trace"),
        ("quarantine", "antidupe.quarantine"),
        ("release", "antidupe.release"),
    ] {
        if name != "trace" && !quarantine {
            continue;
        }
        let command = tree.literal(root, name);
        let id = tree.argument(command, "id", ArgType::Word);
        tree.executes(id, handler);
    }
    let alerts = tree.literal(root, "alerts");
    tree.executes(alerts, "antidupe.alerts");
    let limit = tree.argument(
        alerts,
        "limit",
        ArgType::Integer {
            min: 1,
            max: i32::MAX,
        },
    );
    tree.executes(limit, "antidupe.alerts");
}

fn clear_copied_ids(stack: &mut horizon_client::items::ItemStack) {
    stack.stack_id = StackId::NONE;
    // Components are shared between clones: copied out only for a stack that holds stacks.
    let nested = stack
        .extra
        .as_deref()
        .is_some_and(|d| !d.container.is_empty() || !d.bundle_contents.is_empty());
    if nested && let Some(data) = stack.extra.as_mut().map(std::sync::Arc::make_mut) {
        for (_, child) in &mut data.container {
            clear_copied_ids(child);
        }
        for child in &mut data.bundle_contents {
            clear_copied_ids(child);
        }
    }
}

impl Game<'_> {
    pub(in crate::game) fn refresh_provenance_commands(&mut self) {
        let features = self.level.enabled_features.clone();
        self.build_native_commands(&features);
        self.register_native_commands();
    }

    pub(super) fn command_mint_actor(&self) -> Actor {
        Actor::Command {
            by: self.lan_acting_uuid,
        }
    }

    pub(super) fn prepare_command_mint(
        &self,
        stack: &mut horizon_client::items::ItemStack,
        at: [i32; 3],
        count: Option<u32>,
    ) -> Option<Minted> {
        let mint = crate::game::provenance_mint::MintHost::new(self.lan.as_ref(), self.dim)?;
        if count.is_none() {
            clear_copied_ids(stack);
        }
        let actor = self.command_mint_actor();
        mint.prepare(
            world_items!(self),
            stack,
            MintSource::Command,
            actor,
            Location::Block {
                dim: horizon_client::lan::provenance::dimension_id(self.dim.id()),
                pos: at,
                slot: u16::MAX,
            },
            count,
        )
    }

    pub(super) fn report_command_mint(&self, minted: Option<Minted>) {
        if let Some(minted) = minted
            && let Some(sink) = self.lan.as_ref().and_then(|host| host.hub.provenance())
        {
            sink.minted(&minted);
        }
    }

    pub(super) fn cmd_provenance(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let unavailable = || err("command.unknown.command", &[]);
        let host = self.lan.as_mut().ok_or_else(unavailable)?;
        let level = host
            .hub
            .provenance()
            .ok_or_else(unavailable)?
            .alert_level()
            .max(1);
        if self.ui.registries.permission < level {
            return Err(unavailable());
        }
        if self.command_source.is_some_and(|source| source.silent) {
            return Ok(0);
        }
        let requester = if let Some(conn) = self.lan_acting {
            let guest = host
                .hub
                .guest(conn)
                .filter(|g| host.hub.ops.contains_key(&g.uuid))
                .ok_or_else(unavailable)?;
            ProvenanceRequester::Guest {
                conn,
                uuid: guest.uuid,
            }
        } else if !self.rcon_source
            && self.command_source.is_some_and(|source| {
                !source.origin_player && source.block.is_none() && source.cart.is_none()
            })
        {
            ProvenanceRequester::Console
        } else {
            return Err(unavailable());
        };
        let id_name = id;
        let query = match id_name {
            "antidupe.status" => Query::Status,
            "antidupe.trace" | "antidupe.quarantine" | "antidupe.release" => {
                let Some(Arg::Str(id)) = ctx.get("id") else {
                    return Err(unavailable());
                };
                let parsed =
                    if let Some(hex) = id.strip_prefix("0x").or_else(|| id.strip_prefix("0X")) {
                        u64::from_str_radix(hex, 16)
                    } else {
                        id.parse()
                    };
                let id = parsed.map_err(|_| err("parsing.int.invalid", &[id]))?;
                let stack = StackId::from_raw(id);
                match id_name {
                    "antidupe.quarantine" => Query::Quarantine(stack),
                    "antidupe.release" => Query::Release(stack),
                    _ => Query::Trace(stack),
                }
            }
            "antidupe.alerts" => Query::Alerts {
                limit: match ctx.get("limit") {
                    Some(Arg::Int(n)) => *n as usize,
                    _ => 20,
                },
            },
            _ => return Err(unavailable()),
        };
        if matches!(query, Query::Quarantine(_) | Query::Release(_))
            && !host.hub.quarantine_enabled()
        {
            return Err(unavailable());
        }
        let report = host
            .hub
            .query_provenance(requester, &query)
            .ok_or_else(unavailable)?;
        for line in report.lines {
            self.system_message(Text::literal(line));
        }
        Ok(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{lan_actions::GuestCommand, native_guest_turn_tests::with_guests};
    use horizon_client::{
        chunk::Chunk,
        containers::{BlockEntity, Furnace, FurnaceKind},
        items::ItemStack,
    };
    use horizon_core::provenance::{Flush, Loaded, Sink};
    use horizon_protocol::packets::play::ContainerClick;
    use std::sync::Arc;

    #[derive(Default)]
    struct MintCapture {
        next: std::sync::atomic::AtomicU64,
        events: std::sync::Mutex<Vec<Minted>>,
    }

    impl Sink for MintCapture {
        fn policy(&self) -> horizon_core::provenance::Policy {
            let mut policy = horizon_core::provenance::Policy::default();
            policy.track_stackables = true;
            policy
        }

        fn reserve(&self, count: u32) -> std::ops::Range<u64> {
            let start = 1 + self
                .next
                .fetch_add(u64::from(count), std::sync::atomic::Ordering::Relaxed);
            start..start + u64::from(count)
        }

        fn transaction(
            &self,
            _: &horizon_core::provenance::Transaction<'_>,
        ) -> horizon_core::provenance::Verdict {
            horizon_core::provenance::Verdict::Allow
        }

        fn census(&self, _: &horizon_core::provenance::Census<'_>) {}
        fn alerts(&self, _: &mut Vec<horizon_core::provenance::Alert>) {}
        fn flush(&self, _: Flush) {}
        fn minted(&self, event: &Minted) {
            self.events.lock().unwrap().push(event.clone());
        }
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_command_mints_keep_the_issuer_and_count_inventory_and_overflow() {
        with_guests(|game| {
            let sink = Arc::new(MintCapture::default());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let submit = |game: &mut Game<'_>, command: &str| {
                game.run_guest_command(GuestCommand {
                    conn: 12,
                    permission: 4,
                    command: command.into(),
                    integrated: true,
                    quiet: false,
                })
            };

            assert!(submit(
                game,
                r#"loot give guest13 loot {pools:[{rolls:1,entries:[{type:"minecraft:item",name:"minecraft:diamond"}]}]}"#
            ));
            let loot = std::mem::take(&mut *sink.events.lock().unwrap());
            assert_eq!(loot.len(), 1);
            assert!(matches!(loot[0].actor, Actor::Command { by: Some(12) }));
            assert!(matches!(loot[0].source, MintSource::Command));
            assert_eq!(loot[0].count, 1);

            game.as_guest(13, |g| {
                g.selected = 0;
                g.inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                g.inventory[0] = Some(ItemStack::new("minecraft:diamond", 63));
            })
            .unwrap();
            assert!(submit(game, "give guest13 minecraft:diamond 3"));
            let give = std::mem::take(&mut *sink.events.lock().unwrap());
            assert_eq!(
                give.iter().map(|event| event.count).collect::<Vec<_>>(),
                [1, 2]
            );
            assert!(give.iter().all(|event| matches!(
                event.actor,
                Actor::Command { by: Some(12) }
            ) && matches!(event.source, MintSource::Command)));
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert_eq!(guest.inventory[0].as_ref().unwrap().count, 64);
            assert!(game.dropped.iter().any(|item| item.stack.item.as_ref()
                == "minecraft:diamond"
                && item.stack.count == 2));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_native_collect_mints_successful_block_loot_once() {
        with_guests(|game| {
            let sink = Arc::new(MintCapture::default());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("setblock 4 63 5 stone"));
            assert!(game.run_command("setblock 4 64 5 rail"));
            let level = game.level(game.dim.id()).unwrap();
            let drops = game
                .level_destroy_block(level, [4, 64, 5], true, None, true)
                .unwrap();
            assert_eq!(drops.len(), 1);
            assert_eq!(&*drops[0].item, "minecraft:rail");
            assert!(drops[0].stack_id.is_tracked());
            assert!(game.dropped.is_empty());
            assert!(
                game.level_destroy_block(level, [4, 64, 5], true, None, true)
                    .is_none()
            );
            let events = sink.events.lock().unwrap();
            assert_eq!(events.len(), 1);
            assert!(events[0].id.same_id(drops[0].stack_id));
            assert!(matches!(events[0].source, MintSource::BlockBreak));
        });
    }

    fn assert_source(sink: &dyn Sink, stack: &ItemStack, source: MintSource) {
        assert!(stack.stack_id.is_tracked(), "{stack:?}");
        let report = sink.query(0, &Query::Trace(stack.stack_id));
        assert!(
            report.lines[0].contains(&format!("{source:?}")),
            "{report:?}"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_refuses_packet_transfer_until_operator_release() {
        use horizon_protocol::packets::play::{PlayerAction, Serverbound};
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            let id = sink.reserve(1).start;
            let stack_id = StackId::from_raw(id);
            let mut stack = ItemStack::new("minecraft:purple_shulker_box", 1);
            let mut nested = ItemStack::new("minecraft:totem_of_undying", 1);
            nested.stack_id = stack_id;
            stack.data_mut().container.push((0, nested));
            sink.minted(&Minted {
                tick: 1,
                id: stack_id,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::PlayerSlot {
                    player: 12,
                    slot: 0,
                },
                item: "minecraft:totem_of_undying".into(),
                count: 1,
            });
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_provenance(Some(sink));
            hub.update_guest(12, |guest| {
                guest.inventory[guest.selected] = Some(stack.clone());
            })
            .unwrap();
            game.refresh_provenance_commands();
            assert!(
                game.as_console_in_overworld(
                    |g| g.run_command(&format!("antidupe quarantine {id}"))
                )
            );
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();

            let held = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                guest.inventory[guest.selected].clone()
            };
            let drop = || {
                Serverbound::PlayerAction(PlayerAction {
                    action: 5,
                    pos: [0; 3],
                    direction: 1,
                    sequence: 1,
                })
            };
            game.lan_guest_packet(12, drop());
            assert_eq!(held(game), Some(stack.clone()));
            let state = game.lan.as_ref().unwrap().hub.guest(12).unwrap().menu_state;
            game.lan_guest_packet(
                12,
                Serverbound::ContainerClick(ContainerClick {
                    container: 0,
                    state,
                    slot: 36,
                    button: 0,
                    input: 4,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
            assert_eq!(held(game), Some(stack));
            assert!(game.dropped.is_empty());

            assert!(
                game.as_console_in_overworld(|g| g.run_command(&format!("antidupe release {id}")))
            );
            game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
            game.lan_guest_packet(12, drop());
            assert!(held(game).is_none());
            assert_eq!(game.dropped.len(), 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_quarantine_refuses_placement_pot_and_bundle_use_and_pauses_furnace() {
        use horizon_protocol::packets::play::{Serverbound, UseItemOn};
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("setblock 4 63 5 stone"));
            assert!(game.run_command("setblock 5 64 5 decorated_pot"));
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected quarantine ledger")
            };
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            let hold = |game: &mut Game<'_>, item: &str| {
                let mut stack = ItemStack::new(item, 1);
                stack.stack_id = StackId::from_raw(sink.reserve(1).start);
                sink.minted(&Minted {
                    tick: 1,
                    id: stack.stack_id,
                    item: stack.item.clone(),
                    count: 1,
                    actor: Actor::Server,
                    source: MintSource::Command,
                    at: Location::PlayerSlot {
                        player: 12,
                        slot: 0,
                    },
                });
                assert!(
                    sink.query_as(0, &Query::Quarantine(stack.stack_id), 1, Actor::Server)
                        .lines[0]
                        .ends_with("held.")
                );
                game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
                stack
            };
            let release = |game: &mut Game<'_>, id| {
                assert!(
                    sink.query_as(0, &Query::Release(id), 2, Actor::Server)
                        .lines[0]
                        .ends_with("released.")
                );
                game.lan.as_mut().unwrap().hub.drain_provenance_alerts();
            };
            let equip = |game: &mut Game<'_>, stack| {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.inventory[g.selected] = stack)
                    .unwrap();
            };
            let use_on = |game: &mut Game<'_>, pos, sequence| {
                game.lan_guest_packet(
                    12,
                    Serverbound::UseItemOn(UseItemOn {
                        hand: 0,
                        pos,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence,
                    }),
                );
            };

            let shulker = hold(game, "minecraft:purple_shulker_box");
            let air = game.world.block(4, 64, 5);
            equip(game, Some(shulker.clone()));
            use_on(game, [4, 63, 5], 1);
            assert_eq!(game.world.block(4, 64, 5), air);
            release(game, shulker.stack_id);
            use_on(game, [4, 63, 5], 2);
            assert_ne!(game.world.block(4, 64, 5), air);

            let diamond = hold(game, "minecraft:diamond");
            equip(game, Some(diamond.clone()));
            use_on(game, [5, 64, 5], 3);
            let pot_item = |game: &Game<'_>| {
                game.pot_data([5, 64, 5])
                    .and_then(|tag| tag.get("item").cloned())
            };
            assert!(pot_item(game).is_none());
            release(game, diamond.stack_id);
            use_on(game, [5, 64, 5], 4);
            assert_eq!(
                pot_item(game).unwrap().get("id"),
                Some(&horizon_core::nbt::Tag::String("minecraft:diamond".into()))
            );

            let apple = hold(game, "minecraft:apple");
            let mut bundle = ItemStack::new("minecraft:bundle", 1);
            bundle.data_mut().bundle_contents.push(apple.clone());
            equip(game, Some(bundle.clone()));
            let bundled = |game: &Game<'_>| {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                guest.inventory[guest.selected]
                    .as_ref()
                    .unwrap()
                    .data()
                    .map_or(0, |d| d.bundle_contents.len())
            };
            game.as_guest(12, |g| g.drop_bundle_content(g.selected))
                .unwrap();
            assert_eq!(bundled(game), 1);
            release(game, apple.stack_id);
            game.as_guest(12, |g| g.drop_bundle_content(g.selected))
                .unwrap();
            assert_eq!(bundled(game), 0);

            let ore = hold(game, "minecraft:raw_iron");
            let pos = (6, 64, 5);
            assert!(game.run_command("setblock 6 64 5 furnace"));
            game.world.block_entities.insert(
                pos,
                BlockEntity::Furnace(Furnace {
                    kind: FurnaceKind::Furnace,
                    items: [
                        Some(ore.clone()),
                        Some(ItemStack::new("minecraft:coal", 1)),
                        None,
                    ],
                    lit_remaining: 0,
                    lit_total: 0,
                    cooking_timer: 0,
                    cooking_total: 200,
                    speed: 1.0,
                    recipes_used: Default::default(),
                }),
            );
            game.tick_furnace(pos).unwrap();
            let furnace = |game: &Game<'_>| {
                let BlockEntity::Furnace(f) = &game.world.block_entities[&pos] else {
                    panic!("expected furnace")
                };
                (f.lit_remaining, f.items[1].clone())
            };
            assert_eq!(furnace(game).0, 0);
            assert!(furnace(game).1.is_some());
            release(game, ore.stack_id);
            game.tick_furnace(pos).unwrap();
            assert!(furnace(game).0 > 0);
            assert!(furnace(game).1.is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_forensic_commands_and_gameplay_mints() {
        with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let submit = |game: &mut Game<'_>, conn, permission, command: &str| {
                game.run_guest_command_told(GuestCommand {
                    conn,
                    permission,
                    command: command.into(),
                    integrated: true,
                    quiet: false,
                })
                .unwrap()
            };
            assert!(game.ui.dispatcher.0.find("antidupe").is_none());
            assert!(!game.as_console_in_overworld(|g| g.run_command("antidupe status")));

            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
                dir.path(),
            ) else {
                panic!("expected active ledger")
            };
            let host = game.lan.as_mut().unwrap();
            host.hub.set_provenance(Some(sink.clone()));
            host.hub.ops.insert(12, 3);
            host.hub
                .update_guest(12, |guest| guest.permission = 3)
                .unwrap();
            game.refresh_provenance_commands();
            for command in ["antidupe quarantine 0xabc", "antidupe release 0xabc"] {
                assert!(!game.as_console_in_overworld(|g| g.run_command(command)));
            }
            for command in [
                "antidupe status",
                "antidupe trace 0xabc",
                "antidupe trace 18446744073709551615",
                "antidupe alerts",
                "antidupe alerts 42",
            ] {
                assert!(
                    game.as_console_in_overworld(|g| g.run_command(command)),
                    "{command}"
                );
                let (ok, _) = submit(game, 12, 3, command);
                assert!(ok, "{command}");
                assert!(!submit(game, 13, 0, command).0, "{command}");
                // Even a caller that bypasses the parsed permission filter is
                // refused without an operator identity.
                assert!(!submit(game, 13, 3, command).0, "{command}");
            }
            assert!(!submit(game, 12, 3, "antidupe trace 18446744073709551616").0);
            assert!(
                submit(game, 12, 3, "antidupe status")
                    .1
                    .iter()
                    .any(|text| text.plain().contains("unsighted minted="))
            );

            assert!(game.run_command("setblock 4 63 5 stone"));
            assert!(game.run_command("setblock 4 64 5 rail"));
            assert!(
                game.as_guest(12, |g| g.player_break_block([4, 64, 5]).unwrap())
                    .unwrap()
            );
            let rail = game
                .dropped
                .iter()
                .find(|drop| drop.stack.item.as_ref() == "minecraft:rail")
                .unwrap();
            assert_source(sink.as_ref(), &rail.stack, MintSource::BlockBreak);
            let report = sink.query(0, &Query::Trace(rail.stack.stack_id));
            assert!(report.lines[0].contains("uuid: 12"), "{report:?}");

            let loot_table = "test:antidupe_chest";
            let files = [
                (format!("loot_table/{loot_table}"), vec![br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#.to_vec()]),
                ("loot_table/minecraft:gameplay/fishing".into(), vec![br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:salmon"}]}]}"#.to_vec()]),
            ];
            let loot = horizon_world::loot::LootData::load(
                &game.options.resources,
                &horizon_world::loot::PackOverlay {
                    files: &files,
                    ..horizon_world::loot::PackOverlay::NONE
                },
                game.res.item_defaults(),
            )
            .unwrap();
            game.server_loot.set(Some(Arc::new(loot)));
            assert!(game.run_command(
                r#"setblock 6 64 5 chest{LootTable:"test:antidupe_chest",LootTableSeed:29L}"#
            ));
            let pos = (6, 64, 5);
            game.unpack_loot(crate::game::container_loot::LootTarget::Block(pos), None);
            let chest = game.world.block_entities.get(&pos).unwrap();
            let emerald = chest
                .slots()
                .iter()
                .flatten()
                .find(|stack| stack.item.as_ref() == "minecraft:emerald")
                .unwrap();
            assert_source(sink.as_ref(), emerald, MintSource::LootChest);

            assert!(game.run_command("summon minecraft:sheep 9 64 5"));
            assert!(game.run_command("kill @e[type=minecraft:sheep]"));
            let meat = game
                .dropped
                .iter()
                .find(|drop| drop.stack.item.as_ref() == "minecraft:mutton")
                .unwrap();
            assert_source(sink.as_ref(), &meat.stack, MintSource::MobDrop);

            game.as_guest(12, |g| {
                g.inventory[0] = Some(ItemStack::new("minecraft:fishing_rod", 1));
                g.selected = 0;
                g.fishing_fallback_reference();
            })
            .unwrap();
            let salmon = game
                .dropped
                .iter()
                .find(|drop| drop.stack.item.as_ref() == "minecraft:salmon")
                .unwrap();
            assert_source(sink.as_ref(), &salmon.stack, MintSource::Fishing);

            let furn_pos = (8, 64, 8);
            assert!(game.run_command("setblock 8 64 8 furnace"));
            game.world.block_entities.insert(
                furn_pos,
                BlockEntity::Furnace(Furnace {
                    kind: FurnaceKind::Furnace,
                    items: [
                        Some(ItemStack::new("minecraft:raw_iron", 1)),
                        Some(ItemStack::new("minecraft:coal", 1)),
                        None,
                    ],
                    lit_remaining: 5,
                    lit_total: 200,
                    cooking_timer: 199,
                    cooking_total: 200,
                    speed: 1.0,
                    recipes_used: Default::default(),
                }),
            );
            game.tick_furnace(furn_pos).unwrap();
            let BlockEntity::Furnace(furnace) = &game.world.block_entities[&furn_pos] else {
                panic!("furnace")
            };
            assert_source(
                sink.as_ref(),
                furnace.items[2].as_ref().unwrap(),
                MintSource::Smelt,
            );

            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.craft_grid[0] = Some(ItemStack::new("minecraft:oak_log", 1));
                })
                .unwrap();
            let click = ContainerClick {
                container: 0,
                state: 0,
                slot: 0,
                button: 0,
                input: 0,
                changed: Vec::new(),
                carried: None,
            };
            assert!(game.lan_inventory_click(12, &click));
            let crafted = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .carried
                .as_ref()
                .unwrap();
            assert_eq!(crafted.item.as_ref(), "minecraft:oak_planks");
            assert_source(sink.as_ref(), crafted, MintSource::Craft);

            assert!(game.run_command(r#"loot spawn 4 64 5 loot {pools:[{rolls:1,entries:[{type:"minecraft:item",name:"minecraft:diamond"}]}]}"#));
            let drop = game
                .dropped
                .iter()
                .find(|drop| drop.stack.item.as_ref() == "minecraft:diamond")
                .unwrap();
            assert_source(sink.as_ref(), &drop.stack, MintSource::Command);
            sink.flush(Flush::Save);
            assert!(dir.path().join("horizon-antidupe/wal.log").is_file());
        });
    }
}
