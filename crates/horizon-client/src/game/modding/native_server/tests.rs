use super::*;
use horizon_client::chunk::block_entity::BlockEntity;

/// A stack the API can't express is kept for the world instead of ending the action:
/// an item it has no key for, or components it has no value for; the rest converts.
#[test]
fn a_stack_the_api_cant_express_is_kept() {
    crate::game::api_values::prepare_stack_boundary_tests();
    let mut kept = Vec::new();
    let unknown = ItemStack::new("test:not_an_item", 3);
    let mut odd_components = ItemStack::new("minecraft:stick", 2);
    // A removal entry must be the empty compound; this one isn't.
    odd_components
        .data_mut()
        .set_other("!minecraft:damage", Some(horizon_core::nbt::Tag::Int(1)));
    assert!(matches!(
        odd_components.try_into_api(),
        Err(horizon_gameplay::api_values::StackReadError::InvalidComponents(_))
    ));
    let plain = ItemStack::new("minecraft:stick", 5);
    assert_eq!(api_stack_or_keep(Some(unknown.clone()), &mut kept), None);
    assert_eq!(
        api_stack_or_keep(Some(odd_components.clone()), &mut kept),
        None
    );
    assert_eq!(api_stack_or_keep(None, &mut kept), None);
    assert_eq!(
        api_stack_or_keep(Some(plain.clone()), &mut kept),
        Some(plain.try_into_api().unwrap())
    );
    assert_eq!(kept, vec![unknown, odd_components]);
}

/// Box bounds come from mod code: one that is not finite reads no orb and never
/// panics, and an inverted box reads what the ordered one does.
#[test]
#[ignore = "daily"]
fn experience_orbs_refuse_bounds_that_are_not_finite_and_swap_an_inverted_box() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.options.dedicated = Some(Vec::new());
    let at = horizon_core::geometry::Vec3::new(1.0, 70.0, 1.0);
    game.orbs.push(horizon_client::entities::ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        id: 40,
        position: at,
        previous: at,
        velocity: horizon_core::geometry::Vec3::ZERO,
        value: 3,
        age: 0,
        on_ground: true,
        support: Default::default(),
        count: 1,
        fire_ticks: 0,
        ticks: 0,
        health: 5,
        air: 300,
        no_gravity: true,
        following: None,
        first_tick: false,
        size_answer: None,
    });
    let dimension = game.dim.id().to_owned();
    let ids = |game: &Game<'_>, min, max| -> Vec<u32> {
        game.experience_orbs(&dimension, min, max)
            .into_iter()
            .map(|orb| orb.id)
            .collect()
    };
    assert_eq!(ids(&game, [0.0, 69.0, 0.0], [2.0, 71.0, 2.0]), [40]);
    for (min, max) in [
        ([f64::NAN, 69.0, 0.0], [2.0, 71.0, 2.0]),
        ([0.0, 69.0, 0.0], [2.0, f64::NAN, 2.0]),
        ([f64::NEG_INFINITY, 69.0, 0.0], [2.0, 71.0, 2.0]),
        ([0.0, 69.0, 0.0], [2.0, 71.0, f64::INFINITY]),
        ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]),
    ] {
        assert_eq!(ids(&game, min, max), Vec::<u32>::new(), "{min:?} {max:?}");
    }
    assert_eq!(ids(&game, [2.0, 69.0, 0.0], [0.0, 71.0, 2.0]), [40]);
    assert_eq!(ids(&game, [2.0, 71.0, 2.0], [0.0, 69.0, 0.0]), [40]);
    game.orbs.update(0, |o| {
        o.position = horizon_core::geometry::Vec3::new(15.0, 64.0, -2.5);
        o.size_answer = Some(horizon_client::pose::SizeAnswer {
            pose: mod_api::Pose::Standing,
            vanilla: o.vanilla_dims(),
            size: Some([10.0, 0.5, 0.2]),
        });
    });
    assert_eq!(ids(&game, [10.0, 64.0, -3.0], [11.0, 65.0, -2.0]), [40]);
}

/// A mod's `announce` reaches the dedicated server's event stream and nothing else's.
/// The integrated server thread keeps the launch configuration (`options.dedicated`) too,
/// so it cannot be what decides.
#[test]
#[ignore = "daily"]
fn server_events_are_posted_only_on_the_dedicated_role() {
    use crate::game::execution_role::ExecutionRole;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.options.dedicated = Some(Vec::new());
    for (role, posted) in [
        (ExecutionRole::DedicatedServer, true),
        (ExecutionRole::IntegratedServer, false),
        (ExecutionRole::Client, false),
    ] {
        game.options.execution_role = role;
        assert_eq!(
            game.native_server_event("Alex", 7, "hello"),
            posted,
            "{role:?}"
        );
    }
}

fn with_command_sources(test: impl FnOnce(&mut Game<'_>)) {
    use horizon_client::{chunk::Chunk, command_block::CommandBlock};
    use horizon_core::geometry::Vec3;
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.build_registries();
        game.register_native_commands();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:command_block")
            .unwrap();
        game.world.set(1, 64, 1, state).unwrap();
        game.world.block_entities.insert(
            (1, 64, 1),
            BlockEntity::CommandBlock(Box::new(CommandBlock {
                command: "execute in minecraft:the_nether run origin".into(),
                condition_met: true,
                ..Default::default()
            })),
        );
        let mut cart = super::super::minecarts::Minecart::new(
            99,
            super::super::minecarts::CartKind::CommandBlock,
            Vec3::new(1.0, 64.0, 1.0),
        );
        cart.command.command = "origin".into();
        game.carts.push(cart);
        test(game);
    });
}

#[test]
#[ignore = "daily"]
fn native_command_feedback_respects_track_output_and_silence() {
    use super::super::commands::execute::Source;
    with_command_sources(|game| {
        let source = Source {
            block: Some((1, 64, 1)),
            silent: false,
            ..game.server_source()
        };
        for track in [true, false] {
            if let Some(BlockEntity::CommandBlock(block)) =
                game.world.block_entities.get_mut(&(1, 64, 1))
            {
                block.track_output = track;
                block.last_output = None;
            }
            game.with_source(source, |game| game.native_feedback(Text::literal("answer")));
            let Some(BlockEntity::CommandBlock(block)) = game.world.block_entities.get(&(1, 64, 1))
            else {
                panic!("block missing")
            };
            assert_eq!(block.last_output.is_some(), track);
        }
        game.chat_capture = Some(Vec::new());
        game.with_source(
            Source {
                silent: true,
                block: None,
                ..source
            },
            |game| game.native_feedback(Text::literal("silent")),
        );
        assert!(game.chat_capture.take().unwrap().is_empty());
        assert!(game.command_source.is_none());
        game.as_guest(12, |game| {
            let source = game.server_source();
            game.with_source(source, |game| {
                assert!(matches!(
                    game.native_command_origin(4),
                    Ok(mod_api::CommandSource::Console { .. })
                ));
            });
        })
        .unwrap();
        game.exec.functions.push("test:outer".into());
        assert!(game.native_run_command("list"));
        assert_eq!(game.exec.functions, ["test:outer"]);
    });
}

type Heard = Vec<(&'static str, u32, u128, &'static str, [i32; 2])>;
/// Logs each of the watch trio: (hook, player id, UUID, level, chunk).
struct Watcher(std::sync::Arc<std::sync::Mutex<Heard>>);
impl Watcher {
    fn log(&self, hook: &'static str, player: PlayerRef, chunk: mod_api::ChunkRef) {
        self.0.lock().unwrap().push((
            hook,
            player.entity().id(),
            player.uuid(),
            chunk.level().dimension_id(),
            chunk.pos(),
        ));
    }
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Watcher {
    fn chunk_watch(&self, _: &mut dyn mod_api::ServerHost, e: &mut mod_api::ChunkWatchEvent) {
        self.log("watch", e.player, e.chunk);
    }
    fn chunk_sent(&self, _: &mut dyn mod_api::ServerHost, e: &mut mod_api::ChunkSentEvent) {
        self.log("sent", e.player, e.chunk);
    }
    fn chunk_unwatch(&self, _: &mut dyn mod_api::ServerHost, e: &mut mod_api::ChunkUnwatchEvent) {
        self.log("unwatch", e.player, e.chunk);
    }
}

/// `ChunkWatchEvent`: the hub's records reach the mods in order, each
/// with the player (entity id and UUID, even after they left) and the
/// chunk in its level; a level the server doesn't hold is skipped.
#[test]
#[ignore = "daily"]
fn the_hubs_chunk_watches_reach_the_mods_in_order() {
    use horizon_client::lan::chunk_watch::{
        ChunkWatch, ChunkWatchKind, ChunkWatchLog, LevelWatches,
    };
    let heard = std::sync::Arc::default();
    let mods = vec![mod_api::ModEntry::new(
        "watch",
        Box::new(Watcher(std::sync::Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::native_item_places::tests::open_to_lan(game);
            let here = game.dim.id();
            let watch = |kind, chunk| ChunkWatch {
                kind,
                uuid: 127,
                entity_id: 42,
                chunk,
            };
            let run = |dimension: &str, watches| LevelWatches {
                dimension: dimension.into(),
                watches,
            };
            game.lan.as_mut().unwrap().hub.chunk_watches = ChunkWatchLog::new(vec![
                run(
                    here,
                    vec![
                        watch(ChunkWatchKind::Watch, [1, 2]),
                        watch(ChunkWatchKind::Sent, [1, 2]),
                    ],
                ),
                run(
                    "minecraft:nowhere",
                    vec![watch(ChunkWatchKind::Unwatch, [0, 0])],
                ),
                run(here, vec![watch(ChunkWatchKind::Unwatch, [1, 2])]),
            ]);
            game.run_chunk_watches();
            assert!(game.lan.as_ref().unwrap().hub.chunk_watches.is_empty());
            assert_eq!(
                *heard.lock().unwrap(),
                [
                    ("watch", 42, 127, here, [1, 2]),
                    ("sent", 42, 127, here, [1, 2]),
                    ("unwatch", 42, 127, here, [1, 2]),
                ]
            );
        });
    });
}

fn player_guest() -> Guest {
    use horizon_client::lan::{Joined, PlayerSender};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::atomic::{AtomicI32, AtomicUsize};
    let (tx, _rx) = std::sync::mpsc::channel();
    Guest::new(
        Joined {
            conn: 1,
            uuid: 123,
            name: "guest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        1,
        [0.0; 3],
        10,
    )
}

#[test]
fn player_reads_use_guest_mode_and_abilities() {
    let mut guest = player_guest();
    guest.abilities.flying_speed = 0.08;
    let read = PlayerRead::Guest(&guest);
    assert_eq!(read.mode(), 0);
    assert_eq!(
        read.food(),
        None,
        "food is unavailable before body creation"
    );
    assert_eq!(
        read.abilities(),
        Some(mod_api::PlayerAbilities::from(
            mod_api::__private::built::PlayerAbilities {
                invulnerable: false,
                flying: false,
                may_fly: false,
                instabuild: false,
                may_build: true,
                fly_speed: 0.08,
                walk_speed: 0.1,
            }
        ))
    );
    guest.game_mode = 1;
    guest.abilities.update_for_mode(1);
    guest.abilities.flying = true;
    let read = PlayerRead::Guest(&guest);
    assert_eq!(read.mode(), 1);
    assert_eq!(
        read.abilities(),
        Some(mod_api::PlayerAbilities::from(
            mod_api::__private::built::PlayerAbilities {
                invulnerable: true,
                flying: true,
                may_fly: true,
                instabuild: true,
                may_build: true,
                fly_speed: 0.08,
                walk_speed: 0.1,
            }
        ))
    );
    guest.game_mode = 3;
    guest.abilities.update_for_mode(3);
    let abilities = PlayerRead::Guest(&guest).abilities().unwrap();
    assert!(!abilities.may_build && !abilities.instabuild && abilities.may_fly);
}

fn tree(commands: &[mod_api::Command]) -> (Value, HashMap<String, u8>, Vec<String>) {
    command_tree(commands, |name| name == "give", &HashMap::new())
}

fn stack(item: &str, count: u32) -> Option<ItemStack> {
    Some(ItemStack::new(item, count))
}

#[test]
fn orbs_are_found_by_their_half_block_box() {
    use horizon_client::entities::ExperienceOrb;
    use horizon_core::geometry::Vec3;
    // A block's cell, as a mod asks for a broken block's drops.
    let meets = orb_meets([10.0, 64.0, -3.0], [11.0, 65.0, -2.0]);
    let at = |x, y, z| meets(ExperienceOrb::box_at(Vec3::new(x, y, z)));
    assert!(at(10.5, 64.2, -2.5), "inside");
    assert!(at(11.2, 64.0, -2.5), "its box reaches in");
    assert!(at(10.5, 63.6, -2.5), "standing just below");
    assert!(!at(11.25, 64.0, -2.5), "a face touching");
    assert!(!at(10.5, 63.5, -2.5), "its top touching");
    assert!(!at(10.5, 65.0, -2.5), "standing on top");
}

#[test]
fn whole_stacks_are_given_onto_equal_stacks_only() {
    use super::super::inventory_add;
    let mut inv = vec![stack("minecraft:dirt", 64); 36];
    inv[2] = stack("minecraft:iron_sword", 1);
    inv[2].as_mut().unwrap().damage = 5;
    inv[5] = stack("minecraft:arrow", 60);
    inv[7] = None;
    inv[20] = None;
    let mut off = stack("minecraft:arrow", 62);

    // A damaged sword never joins another stack: the first free slot.
    let mut sword = stack("minecraft:iron_sword", 1).unwrap();
    sword.damage = 40;
    let mut hotbar_pop = [0; 10];
    assert!(!inventory_add(
        &mut inv,
        &mut off,
        5,
        1,
        false,
        true,
        &mut hotbar_pop,
        &mut sword
    ));
    assert_eq!(inv[7].as_ref().unwrap().damage, 40, "its damage is kept");
    assert_eq!(inv[2].as_ref().unwrap().damage, 5);

    // Arrows: the selected slot, then the off hand, then a free slot,
    // and what is left over comes back.
    let mut arrows = stack("minecraft:arrow", 80).unwrap();
    assert!(inventory_add(
        &mut inv,
        &mut off,
        5,
        64,
        false,
        false,
        &mut hotbar_pop,
        &mut arrows
    ));
    assert_eq!(inv[5].as_ref().unwrap().count, 64);
    assert_eq!(off.as_ref().unwrap().count, 64);
    assert_eq!(inv[20].as_ref().unwrap().count, 64);
    assert_eq!(arrows.count, 80 - 4 - 2 - 64);

    // A full inventory with an empty off hand takes nothing.
    let mut off = None;
    let mut apple = stack("minecraft:apple", 3).unwrap();
    assert!(inventory_add(
        &mut inv,
        &mut off,
        0,
        64,
        false,
        false,
        &mut hotbar_pop,
        &mut apple
    ));
    assert!(off.is_none(), "never into an empty off hand (getFreeSlot)");
    assert_eq!(apple.count, 3);
}

#[test]
fn usages_merge_into_one_tree_with_runnable_nodes() {
    let (t, levels, problems) = tree(&[
        mod_api::Command::new("balance [player:player]"),
        mod_api::Command::new("pay <player:player> <amount:integer>"),
        mod_api::Command::op("eco give <player:player> <amount:integer>", 3),
        mod_api::Command::op("eco take <player:player> <amount:integer>", 3),
    ]);
    assert!(problems.is_empty(), "{problems:?}");
    let c = &t["children"];
    assert_eq!(c["balance"]["executable"], true);
    assert_eq!(c["balance"]["children"]["player"]["executable"], true);
    assert_eq!(
        c["balance"]["children"]["player"]["parser"],
        "minecraft:entity"
    );
    assert_eq!(c["pay"]["executable"], false);
    assert_eq!(c["pay"]["children"]["player"]["executable"], false);
    let amount = &c["pay"]["children"]["player"]["children"]["amount"];
    assert_eq!(amount["executable"], true);
    assert_eq!(amount["parser"], "brigadier:integer");
    assert!(amount.get("children").is_none());
    assert_eq!(c["eco"]["permissions"]["permission"]["level"], "admins");
    assert!(c["eco"]["children"]["give"].is_object());
    assert!(c["eco"]["children"]["take"].is_object());
    assert!(c["pay"].get("permissions").is_none());
    assert_eq!(levels["eco"], 3);
    assert_eq!(levels["pay"], 0);
}

#[test]
fn a_usage_with_another_string_kind_is_left_out_in_either_order() {
    for (first, second, line, other) in [
        (
            "foo <value:word>",
            "foo <value:text>",
            "foo hello",
            "foo hello world",
        ),
        (
            "foo <value:text>",
            "foo <value:word>",
            "foo hello world",
            "foo hello",
        ),
    ] {
        let (tree, _, problems) =
            tree(&[mod_api::Command::new(first), mod_api::Command::new(second)]);
        assert_eq!(problems.len(), 1, "{first} then {second}: {problems:?}");
        assert!(problems[0].starts_with(&format!("`{second}`")));
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        let registries = horizon_client::command::Registries::default();
        assert!(dispatcher.parse(line, &registries).executable().is_ok());
        // The kept kind decides: `word` stops at the space, `text` takes it all.
        let kept_greedy = first.contains(":text");
        assert_eq!(
            dispatcher.parse(other, &registries).executable().is_ok(),
            kept_greedy,
            "{first} then {second}: {other}"
        );
    }
}

const POSITIONED: &str = "kinds <at:vec3> <by:vec3_uncentered> <at2:vec2> <by2:vec2_uncentered> \
     <column:column_pos> <look:rotation> <level:dimension> <tag:nbt>";

#[test]
fn position_rotation_dimension_and_nbt_kinds_are_vanillas_parsers() {
    let (tree, _, problems) = tree(&[mod_api::Command::new(POSITIONED)]);
    assert!(problems.is_empty(), "{problems:?}");
    let mut node = &tree["children"]["kinds"];
    for (name, parser) in [
        ("at", "minecraft:vec3"),
        ("by", "minecraft:vec3"),
        ("at2", "minecraft:vec2"),
        ("by2", "minecraft:vec2"),
        ("column", "minecraft:column_pos"),
        ("look", "minecraft:rotation"),
        ("level", "minecraft:dimension"),
        ("tag", "minecraft:nbt_compound_tag"),
    ] {
        node = &node["children"][name];
        assert_eq!(node["parser"], parser, "{name}");
        assert_eq!(
            node["uncentered"] == true,
            matches!(name, "by" | "by2"),
            "{name}"
        );
    }
}

#[test]
fn vec3_and_vec3_uncentered_do_not_share_a_node() {
    let (_, _, problems) = tree(&[
        mod_api::Command::new("go <to:vec3>"),
        mod_api::Command::new("go <to:vec3_uncentered>"),
    ]);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("another kind"), "{problems:?}");
}

#[test]
fn vec2_and_vec2_uncentered_do_not_share_a_node() {
    let (_, _, problems) = tree(&[
        mod_api::Command::new("go2 <to:vec2>"),
        mod_api::Command::new("go2 <to:vec2_uncentered>"),
    ]);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("another kind"), "{problems:?}");
}

#[test]
fn positions_and_rotations_resolve_against_the_source() {
    let (tree, _, problems) = tree(&[mod_api::Command::new(POSITIONED)]);
    assert!(problems.is_empty(), "{problems:?}");
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    let registries = horizon_client::command::Registries::default();
    let (origin, rotation) = ([10.0, 70.0, -2.0], [45.0, 30.0]);
    let value = |line: &str, name: &str, kind: &str| {
        let parsed = dispatcher.parse(line, &registries);
        let (context, _) = parsed.executable().unwrap();
        let Some(Arg::Coords(coordinates)) = context.get(name) else {
            panic!("{name} is a position")
        };
        let range = context.args.iter().find(|a| a.name == name).unwrap().range;
        let ty = parsed_type(&dispatcher, &context.nodes, range);
        assert_eq!(
            format!("{ty:?}"),
            format!("{:?}", Some(parser(kind).unwrap().2)),
            "{name}: the type comes from the parsed node"
        );
        positional_value(
            ty.as_ref(),
            coordinates,
            coordinates.position(origin, rotation),
            rotation,
        )
    };
    let relative = "kinds ~1 ~ ~-1 ~1 ~ ~-1 ~2 ~-3 ~2 ~-3 ~3 ~-4 ~10 ~-5 minecraft:the_nether {}";
    assert_eq!(
        value(relative, "at", "vec3"),
        mod_api::CommandArgumentValue::Vec3([11.0, 70.0, -3.0])
    );
    assert_eq!(
        value(relative, "at2", "vec2"),
        mod_api::CommandArgumentValue::Vec2([12.0, -5.0])
    );
    assert_eq!(
        value(relative, "by2", "vec2_uncentered"),
        mod_api::CommandArgumentValue::Vec2([12.0, -5.0])
    );
    assert_eq!(
        value(relative, "column", "column_pos"),
        mod_api::CommandArgumentValue::ColumnPos([13, -6])
    );
    assert_eq!(
        value(relative, "look", "rotation"),
        mod_api::CommandArgumentValue::Rotation([55.0, 25.0])
    );
    // A whole `x` and `z` is centred by `vec3`/`vec2` and kept by `vec3_uncentered`/`vec2_uncentered`.
    let absolute = "kinds 5 64 -7 5 64 -7 5 -7 5 -7 0 0 0 0 minecraft:overworld {}";
    assert_eq!(
        value(absolute, "at", "vec3"),
        mod_api::CommandArgumentValue::Vec3([5.5, 64.0, -6.5])
    );
    assert_eq!(
        value(absolute, "by", "vec3_uncentered"),
        mod_api::CommandArgumentValue::Vec3([5.0, 64.0, -7.0])
    );
    assert_eq!(
        value(absolute, "at2", "vec2"),
        mod_api::CommandArgumentValue::Vec2([5.5, -6.5])
    );
    assert_eq!(
        value(absolute, "by2", "vec2_uncentered"),
        mod_api::CommandArgumentValue::Vec2([5.0, -7.0])
    );
}

#[test]
fn a_dimension_the_world_lacks_is_refused_and_an_nbt_argument_is_a_compound() {
    let refusal = dimension_value("minecraft:nowhere", |_| None).unwrap_err();
    assert_eq!(refusal.key, "argument.dimension.invalid");
    let mut expected = horizon_core::nbt::Compound::new();
    expected.insert("answer".into(), horizon_core::nbt::Tag::Byte(42));
    assert_eq!(
        nbt_value("{answer:42b}").unwrap(),
        mod_api::CommandArgumentValue::Nbt(expected)
    );
}

#[test]
fn every_supported_kind_has_a_parser() {
    assert!(
        argument_kinds::KINDS
            .into_iter()
            .all(|kind| parser(kind).is_some())
    );
}

/// A test mod's argument type: named machines, one word, completed by prefix.
struct MachineArgument;

impl mod_api::CommandArgumentType for MachineArgument {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Word
    }

    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        match input {
            "press" | "furnace" => Ok(input.to_owned()),
            _ => Err(mod_api::CommandArgumentError::new(
                mod_api::Text::translate(
                    "test.commands.machine.unknown",
                    vec![mod_api::Text::literal(input)],
                ),
            )),
        }
    }

    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        prefix: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        ["press", "furnace"]
            .into_iter()
            .filter(|machine| machine.starts_with(prefix))
            .map(mod_api::CommandSuggestion::new)
            .collect()
    }
}

struct HostileArgument;

impl mod_api::CommandArgumentType for HostileArgument {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Word
    }
    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        if input == "panic" {
            panic!("parser")
        }
        Ok(input.into())
    }
    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        prefix: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        match prefix {
            "panic" => panic!("completer"),
            "text" => vec![mod_api::CommandSuggestion::new("a".repeat(32768))],
            "tip" => vec![mod_api::CommandSuggestion::with_tooltip(
                "ok",
                "a".repeat(65536),
            )],
            "unicode" => vec![mod_api::CommandSuggestion::with_tooltip(
                "ok",
                "\0".repeat(32768),
            )],
            _ => vec![mod_api::CommandSuggestion::with_tooltip(
                "a".repeat(32767),
                "a".repeat(65535),
            )],
        }
    }
}

#[test]
fn hostile_argument_callbacks_are_refused_without_losing_the_dispatcher() {
    let arguments: CommandArguments = HashMap::from([(
        "test:hostile".into(),
        Arc::new(HostileArgument) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (tree, _, problems) = super::command_tree(
        &[mod_api::Command::new("probe <value:test:hostile>")],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty());
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    for prefix in ["panic", "text", "tip", "unicode"] {
        let input = format!("probe {prefix}");
        let parsed = dispatcher.parse(&input, &registries);
        assert_eq!(parsed.executable().is_err(), prefix == "panic");
        let (_, suggestions) = dispatcher.suggestions(&parsed, input.len(), &registries);
        assert!(suggestions.is_empty(), "{prefix}");
    }
    let input = "probe valid";
    let parsed = dispatcher.parse(input, &registries);
    let (_, suggestions) = dispatcher.suggestions(&parsed, input.len(), &registries);
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].text.len(), 32767);
}

#[test]
fn panicking_argument_kind_is_left_out_of_the_tree() {
    struct PanicKind;
    impl mod_api::CommandArgumentType for PanicKind {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            panic!("kind")
        }
        fn parse(&self, _: &str) -> Result<String, mod_api::CommandArgumentError> {
            unreachable!()
        }
        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            _: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            unreachable!()
        }
    }
    let arguments: CommandArguments = HashMap::from([(
        "test:panic".into(),
        Arc::new(PanicKind) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (_, _, problems) = super::command_tree(
        &[mod_api::Command::new("probe <value:test:panic>")],
        |_| false,
        &arguments,
    );
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("panicked"));
}

struct Machines;

#[mod_api::__subscriptions]
impl mod_api::Hooks for Machines {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_command_argument("machine", MachineArgument);
    }
}

#[test]
fn a_registered_argument_type_parses_and_completes_its_values() {
    mod_platform::__private::part_tests::install_parts_fixture(&[mod_api::ModEntry::new(
        "test",
        Box::new(Machines),
    )])
    .unwrap();
    let arguments = command_arguments();
    assert!(arguments.contains_key("test:machine"));

    let (tree, _, problems) = super::command_tree(
        &[mod_api::Command::new("machine use <machine:test:machine>")],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let machine = &tree["children"]["machine"]["children"]["use"]["children"]["machine"];
    assert_eq!(machine["custom_argument"], "test:machine");
    assert_eq!(machine["suggestions"], "minecraft:ask_server");
    assert_eq!(machine["properties"], json!({"type": "word"}));

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    let parsed = dispatcher.parse("machine use press", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("machine"),
        Some(&Arg::Custom {
            kind: "test:machine".into(),
            value: "press".into(),
        })
    );
    assert!(
        dispatcher
            .parse("machine use banana", &registries)
            .executable()
            .is_err(),
        "the mod's parser rejects what it does not know"
    );

    let typed = "machine use pr";
    let parse = dispatcher.parse(typed, &registries);
    let (_, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["press"]
    );
}

#[test]
fn the_player_name_kind_completes_names_only_and_refuses_a_selector() {
    let (tree, _, problems) = tree(&[mod_api::Command::new("seen <who:player_name>")]);
    assert!(problems.is_empty(), "{problems:?}");
    let who = &tree["children"]["seen"]["children"]["who"];
    assert_eq!(who["parser"], "minecraft:game_profile");
    assert_eq!(who["suggestions"], "minecraft:ask_server");

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &command_arguments(),
    );
    let registries = horizon_client::command::Registries {
        players: vec!["Alex".into(), "Steve".into()],
        ..Default::default()
    };
    let typed = "seen ";
    let parse = dispatcher.parse(typed, &registries);
    let (_, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    let texts: Vec<_> = suggestions.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, ["Alex", "Steve"], "no selector is offered");
    let parsed = dispatcher.parse("seen Alex", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("who"),
        Some(&Arg::Custom {
            kind: argument_kinds::MOD_ID.into(),
            value: "Alex".into(),
        })
    );
    assert!(
        dispatcher
            .parse("seen @p", &registries)
            .executable()
            .is_err(),
        "a selector is not a name"
    );
}

#[test]
fn the_id_kind_reads_a_free_identifier_with_no_registry() {
    let (tree, _, problems) = tree(&[mod_api::Command::new("map fullrender <world:id>")]);
    assert!(problems.is_empty(), "{problems:?}");
    let world = &tree["children"]["map"]["children"]["fullrender"]["children"]["world"];
    assert_eq!(world["parser"], "minecraft:resource_location");
    assert!(
        world.get("properties").is_none(),
        "ResourceLocationArgument carries no properties"
    );
    // The free `id` has no list of its own: its node asks the server, which answers from the
    // mods' own suggestions (`tab_complete`), so an unmodded client is not left with nothing.
    assert_eq!(world["suggestions"], "minecraft:ask_server");

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    let registries = horizon_client::command::Registries::default();
    for (line, id) in [
        ("map fullrender minecraft:overworld", "minecraft:overworld"),
        ("map fullrender mymod:custom", "mymod:custom"),
        ("map fullrender overworld", "minecraft:overworld"),
    ] {
        let parsed = dispatcher.parse(line, &registries);
        let (context, _) = parsed.executable().unwrap_or_else(|e| {
            panic!("{line}: {}", e.message.plain());
        });
        assert_eq!(context.get("world"), Some(&Arg::Str(id.into())), "{line}");
    }
    for refused in [
        "map fullrender Minecraft:overworld",
        "map fullrender minecraft:overworld:again",
        "map fullrender 50%stone,50%dirt",
    ] {
        assert!(
            dispatcher.parse(refused, &registries).executable().is_err(),
            "{refused}"
        );
    }
}

/// A test mod's argument type for a WorldEdit-style pattern list: the greedy text holds
/// several tokens, and the completion is for the one being typed.
struct PatternArgument;

impl mod_api::CommandArgumentType for PatternArgument {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Greedy
    }

    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        Ok(input.trim().to_owned())
    }

    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        prefix: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        let start = prefix.rfind(' ').map_or(0, |space| space + 1);
        ["stone", "dirt"]
            .into_iter()
            .filter(|block| block.starts_with(&prefix[start..]))
            .map(|block| mod_api::CommandSuggestion::new(block).replacing_from(start))
            .collect()
    }
}

#[test]
fn a_greedy_argument_completes_the_token_being_typed() {
    let arguments: CommandArguments = HashMap::from([(
        "test:pattern".into(),
        Arc::new(PatternArgument) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (tree, _, problems) = super::command_tree(
        &[mod_api::Command::new("replace <pattern:test:pattern>")],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();

    // The second token: the range covers it, and the text in front of it is kept.
    let typed = "replace stone st";
    let parse = dispatcher.parse(typed, &registries);
    let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["stone"]
    );
    assert_eq!(range, (14, typed.len()), "the token, not the whole text");
    assert_eq!(suggestions[0].apply(typed), "replace stone stone");

    // The first token of the text replaces it whole, as before.
    let typed = "replace dir";
    let parse = dispatcher.parse(typed, &registries);
    let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(range, (8, typed.len()));
    assert_eq!(suggestions[0].apply(typed), "replace dirt");
}

struct QuestObjectArgument;

impl mod_api::CommandArgumentType for QuestObjectArgument {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Quotable
    }

    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        prefix: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        let typed = prefix.trim_start_matches(['"', '\'']);
        if "Getting Started".starts_with(typed) {
            vec![mod_api::CommandSuggestion::new("\"Getting Started\"")]
        } else {
            Vec::new()
        }
    }
}

#[test]
fn a_string_usage_and_a_quotable_type_read_a_quoted_phrase_before_the_next_argument() {
    let arguments: CommandArguments = HashMap::from([(
        "test:quest".into(),
        Arc::new(QuestObjectArgument) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (tree, _, problems) = super::command_tree(
        &[
            mod_api::Command::new("saytitle <title:string> <count:integer>"),
            mod_api::Command::new("quests open <object:test:quest> <count:integer>"),
        ],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");

    let title_node = &tree["children"]["saytitle"]["children"]["title"];
    assert_eq!(title_node["parser"], "brigadier:string");
    assert_eq!(title_node["properties"], json!({"type": "phrase"}));
    assert!(title_node.get("suggestions").is_none());

    let object_node = &tree["children"]["quests"]["children"]["open"]["children"]["object"];
    assert_eq!(object_node["parser"], "brigadier:string");
    assert_eq!(object_node["properties"], json!({"type": "phrase"}));
    assert_eq!(object_node["suggestions"], "minecraft:ask_server");

    // `token:<id>` requires a Word type, not Quotable.
    let (_, _, bad_problems) = super::command_tree(
        &[mod_api::Command::new(
            "quests bad <object:token:test:quest>",
        )],
        |_| false,
        &arguments,
    );
    assert_eq!(bad_problems.len(), 1);

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();

    for (line, expected) in [
        ("saytitle hello 3", "hello"),
        (r#"saytitle "Some Title" 3"#, "Some Title"),
        (r#"saytitle "a \"b\" \\ c" 3"#, r#"a "b" \ c"#),
        (r#"saytitle "" 3"#, ""),
    ] {
        let parsed = dispatcher.parse(line, &registries);
        let (ctx, _) = parsed.executable().unwrap();
        assert_eq!(ctx.get("title"), Some(&Arg::Str(expected.into())), "{line}");
        assert_eq!(ctx.get("count"), Some(&Arg::Int(3)), "{line}");
    }

    for (line, expected) in [
        ("quests open 0A1B 4", "0A1B"),
        (r##"quests open "#chapter_one" 4"##, "#chapter_one"),
        (r#"quests open 'say "hi"' 4"#, r#"say "hi""#),
        (r#"quests open "" 4"#, ""),
    ] {
        let parsed = dispatcher.parse(line, &registries);
        let (ctx, _) = parsed.executable().unwrap();
        assert_eq!(
            ctx.get("object"),
            Some(&Arg::Custom {
                kind: "test:quest".into(),
                value: expected.into(),
            }),
            "{line}"
        );
        assert_eq!(ctx.get("count"), Some(&Arg::Int(4)), "{line}");
    }

    let err = dispatcher
        .parse(r#"quests open "unclosed"#, &registries)
        .executable()
        .unwrap_err();
    assert_eq!(
        err.message.translation_key(),
        Some("parsing.quote.expected.end")
    );
    assert_eq!(err.cursor, r#"quests open "unclosed"#.len());
}

include!("argument_command_tests.rs");
include!("command_dispatch_tests.rs");
