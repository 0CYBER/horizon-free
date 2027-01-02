//! `CushionItem.useOn`'s `createDefaultStackConfig` (`Entity.applyImplicitComponents`
//! copies the stack's `CUSTOM_NAME`), `Cushion.dropItem`'s suppression for a
//! player with infinite materials, and `BlockAttachedEntity.tick`'s
//! `discard()` when the support goes away (no `entity_die` game event).
use super::super::*;
use horizon_client::chunk::Chunk;
use horizon_client::items::ItemStack;
use horizon_client::mobs::Who;
use horizon_client::text::Text;
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

/// The cushion's position: `Vec3.atCenterOfWithY(4 199 4, 200.0)`.
const AT: [f64; 3] = [4.5, 200.0, 4.5];

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    // `Cushion.dropItem` only drops under `ENTITY_DROPS`, and the blast below
    // only reaches the cushion under `MOB_GRIEFING` (both default on).
    assert!(
        game.ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
            && game
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
    );
    game
}

/// The top face of the stone block a cushion goes on.
fn top_hit() -> Hit {
    Hit {
        pos: [4, 199, 4],
        face: [0, 1, 0],
        point: AT,
        inside: false,
    }
}

/// `/give @s minecraft:white_cushion[minecraft:custom_name='"Seat"']`.
fn named_stack() -> ItemStack {
    let mut stack = ItemStack::new("minecraft:white_cushion", 1);
    stack.data_mut().custom_name = Some(Tag::String("Seat".into()));
    stack
}

fn capture() {
    super::super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
}

fn events() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    super::super::sculk::TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap())
}

/// `CushionItem.useOn` builds the entity with `EntityType.createDefaultStackConfig`,
/// whose `applyComponentsFromItemStack` copies `CUSTOM_NAME` onto the cushion.
#[test]
#[ignore = "daily"]
fn a_placed_cushion_keeps_its_stacks_custom_name() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    assert!(game.place_cushion(&top_hit(), &named_stack()));
    assert_eq!(game.cushions.len(), 1);
    assert_eq!(game.cushions[0].position, Vec3::new(AT[0], AT[1], AT[2]));
    assert_eq!(
        game.cushions[0].custom_name,
        Some(Tag::String("Seat".into())),
        "the placed cushion is named after its stack"
    );
    assert_eq!(
        game.cushions[0]
            .item_stack_with_data()
            .custom_name()
            .as_deref(),
        Some("Seat"),
        "and `getCushionItemStackWithData` hands the name back"
    );
    // An unnamed stack names nothing.
    let plain = ItemStack::new("minecraft:white_cushion", 1);
    game.cushions.clear();
    assert!(game.place_cushion(&top_hit(), &plain));
    assert_eq!(game.cushions[0].custom_name, None);
}

/// `Cushion.applyImplicitComponents` takes the colour only when the stack has one.
#[test]
#[ignore = "daily"]
fn a_cushion_without_its_color_component_is_placed_white() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    let mut stack = ItemStack::new("minecraft:red_cushion", 1);
    assert!(game.place_cushion(&top_hit(), &stack));
    assert_eq!(game.cushions[0].color, super::dye_index("red"));
    game.cushions.clear();
    stack.data_mut().set_other(
        "!minecraft:cushion/color",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(game.place_cushion(&top_hit(), &stack));
    assert_eq!(game.cushions[0].color, super::dye_index("white"));
}

/// `CushionItem.useOn`'s `createDefaultStackConfig`: besides `CUSTOM_NAME`, the
/// stack's `minecraft:entity_data` is merged over the placed cushion
/// (`TypedEntityData.loadInto`), so a command cushion's data — a `CustomName`
/// over the component's, a `color`, `Tags` — is on the entity it places. Data
/// naming another entity type merges nothing.
#[test]
#[ignore = "daily"]
fn a_placed_cushion_keeps_its_stacks_entity_data() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    game.yaw = 100.0;
    let mut stack = named_stack();
    stack.data_mut().set_other(
        "minecraft:entity_data",
        Some(Tag::compound([
            ("id", Tag::String("minecraft:cushion".into())),
            ("CustomName", Tag::String("DataSeat".into())),
            ("color", Tag::String("red".into())),
            ("Tags", Tag::List(vec![Tag::String("spawned".into())])),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(100.5f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(100.5f64.to_bits()),
                ]),
            ),
            (
                "Rotation",
                Tag::List(vec![
                    Tag::Float(75.0f32.to_bits()),
                    Tag::Float(20.0f32.to_bits()),
                ]),
            ),
            ("block_pos", Tag::IntArray(vec![100, 64, 100])),
        ])),
    );
    assert!(game.place_cushion(&top_hit(), &stack));
    let cushion = &game.cushions[0];
    // `CushionItem.useOn` snaps to the clicked placement after configuring:
    // the entity_data Pos/Rotation/block_pos do not move it.
    assert_eq!(cushion.position, Vec3::new(AT[0], AT[1], AT[2]));
    assert_eq!(cushion.pos, [4, 200, 4]);
    assert_eq!(cushion.yaw, 90.0, "yaw 100 snaps to the nearest 90");
    assert_eq!(
        game.persist
            .raw
            .get(&cushion.id)
            .and_then(|raw| raw.get("Rotation")),
        Some(&Tag::List(vec![
            Tag::Float(90.0f32.to_bits()),
            Tag::Float(0.0f32.to_bits())
        ])),
        "and the snap yaw with pitch 0 is what a save writes"
    );
    assert_eq!(
        cushion.custom_name,
        Some(Tag::String("DataSeat".into())),
        "the entity_data CustomName wins over the custom_name component"
    );
    assert_eq!(cushion.color_name(), "red", "and its color applies");
    let raw = game
        .persist
        .raw
        .get(&cushion.id)
        .expect("the placed cushion keeps its loaded tag");
    assert_eq!(
        raw.get("Tags"),
        Some(&Tag::List(vec![Tag::String("spawned".into())])),
        "its Tags stay on the entity"
    );

    // Data naming another type merges nothing: the component name stands.
    let mut stack = named_stack();
    stack.data_mut().set_other(
        "minecraft:entity_data",
        Some(Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("CustomName", Tag::String("Wrong".into())),
        ])),
    );
    game.cushions.clear();
    assert!(game.place_cushion(&top_hit(), &stack));
    assert_eq!(
        game.cushions[0].custom_name,
        Some(Tag::String("Seat".into())),
        "a pig's entity_data does not land on a cushion"
    );
}

/// `createDefaultStackConfig`'s first half for cushions too: the stack's
/// `minecraft:custom_data` is stored as the entity's `data`
/// (`Entity.applyImplicitComponents`), kept on the placed cushion's tag.
#[test]
#[ignore = "daily"]
fn a_placed_cushion_keeps_its_stacks_custom_data() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    let mut stack = ItemStack::new("minecraft:white_cushion", 1);
    stack.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([("keep", Tag::Byte(1))])),
    );
    assert!(game.place_cushion(&top_hit(), &stack));
    let cushion = &game.cushions[0];
    let raw = game
        .persist
        .raw
        .get(&cushion.id)
        .expect("the placed cushion keeps its loaded tag");
    assert_eq!(
        raw.get("data"),
        Some(&Tag::compound([("keep", Tag::Byte(1))])),
        "the stack's custom_data is the cushion's data"
    );
}

/// `Cushion.dropItem` drops nothing when the cause is a player with infinite
/// materials (`hasInfiniteMaterials`, the TNT's owner for a blast), and the
/// item otherwise. `BlockAttachedEntity.hurtServer` passes the damage source's
/// causing entity.
#[test]
#[ignore = "daily"]
fn a_creative_blast_leaves_no_cushion_item() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // (creative, the TNT's owner is a player, the guest behind it, drops)
    for (creative, owner_player, guest, dropped) in [
        // A creative player's TNT: no item.
        (true, true, None, 0),
        // A survival player's: one.
        (false, true, None, 1),
        // A mob's TNT (`PrimedTnt.getOwner`): not a player, so one, whatever
        // the player in place holds.
        (true, false, None, 1),
        // A creative guest's, on the guest's own turn (the hub is out of
        // `self.lan` while it acts): no item.
        (true, true, Some(7), 0),
    ] {
        game.creative = creative;
        game.cushions.clear();
        game.dropped.clear();
        assert!(game.place_cushion(&top_hit(), &named_stack()));
        // `Explosion.getIndirectSourceEntity` of a player's TNT is the player.
        game.combat = Default::default();
        game.combat.blast_owner = Some(if owner_player {
            (1, Text::literal("Steve"))
        } else {
            (700, Text::literal("Zombie"))
        });
        game.combat.blast_owner_player = owner_player;
        game.combat.blast_guest = guest;
        game.lan_acting = guest;
        game.server_explode(
            [4.5, 200.5, 4.5],
            2.0,
            super::super::explosion::BlockInteraction::Keep,
            false,
        )
        .unwrap();
        game.lan_acting = None;
        assert!(game.cushions.is_empty(), "the blast breaks the cushion");
        assert_eq!(
            game.dropped.len(),
            dropped,
            "creative={creative} owner_player={owner_player} guest={guest:?}: \
             the blast's cause decides the drop"
        );
        if dropped == 1 {
            assert_eq!(
                game.dropped[0].stack.custom_name().as_deref(),
                Some("Seat"),
                "a blast that drops the cushion drops it named"
            );
        }
    }
}

/// `BlockAttachedEntity.tick`: a cushion whose support is gone is `discard()`ed
/// and then dropped with `causedBy = null`, which posts no `entity_die`;
/// `kill` (a player's break) still does.
#[test]
#[ignore = "daily"]
fn a_cushion_that_loses_its_support_is_discarded_silently() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    assert!(game.place_cushion(&top_hit(), &named_stack()));
    capture();
    game.break_cushion(0, true);
    assert_eq!(
        events(),
        vec![("minecraft:entity_die", AT, Some(Who::Player))],
        "a player's break kills the cushion"
    );
    assert!(game.dropped.is_empty(), "a creative breaker gets no item");

    assert!(game.place_cushion(&top_hit(), &named_stack()));
    assert!(game.run_command("setblock 4 199 4 air strict"));
    // The next check (100 ticks) finds the anchor gone.
    game.cushions[0].check_interval = 100;
    capture();
    game.tick_cushions();
    assert!(game.cushions.is_empty(), "the cushion is gone");
    assert_eq!(events(), [], "a discarded cushion posts no game event");
    assert_eq!(game.dropped.len(), 1, "it still drops its item");
    assert_eq!(game.dropped[0].stack.custom_name().as_deref(), Some("Seat"));
}

/// `BlockAttachedEntity.hurtServer`: `isInvulnerableToBase` refuses a fire
/// hurt and a lava hurt of a saved-`Invulnerable` cushion. A blast breaks it
/// anyway, as it does a painting or frame (vanilla's blast kills blocklike
/// entities without the refusal; a cushion shares that loop).
#[test]
#[ignore = "daily"]
fn an_invulnerable_cushion_survives_fire_and_lava_but_not_a_blast() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    assert!(game.place_cushion(&top_hit(), &named_stack()));
    let id = game.cushions[0].id;
    game.persist
        .raw
        .insert(id, Tag::compound([("Invulnerable", Tag::Byte(1))]));
    game.creative = false;
    game.combat = Default::default();
    game.server_explode(
        [4.5, 200.5, 4.5],
        2.0,
        super::super::explosion::BlockInteraction::Keep,
        false,
    )
    .unwrap();
    assert!(
        game.cushions.is_empty(),
        "the blast breaks it despite the flag"
    );
    assert_eq!(game.dropped.len(), 1, "and drops its item");

    // A fresh invulnerable cushion for the fire and lava hurts.
    game.dropped.clear();
    game.creative = true;
    assert!(game.place_cushion(&top_hit(), &named_stack()));
    let id = game.cushions[0].id;
    game.persist
        .raw
        .insert(id, Tag::compound([("Invulnerable", Tag::Byte(1))]));
    game.creative = false;

    assert!(game.run_command("setblock 4 200 4 minecraft:fire"));
    game.cushions[0].check_interval = 100;
    game.tick_cushions();
    assert_eq!(game.cushions.len(), 1, "the fire leaves it");
    assert!(game.dropped.is_empty(), "and still drops nothing");
    assert!(game.run_command("setblock 4 200 4 air strict"));

    // The lava hurt is refused the same way (`minecraft:lava` is not in
    // `#bypasses_invulnerability` either).
    assert!(game.run_command("setblock 4 200 4 minecraft:lava"));
    game.cushions[0].check_interval = 100;
    game.tick_cushions();
    assert_eq!(game.cushions.len(), 1, "the lava leaves it");
    assert!(game.dropped.is_empty(), "and still drops nothing");
    assert!(game.run_command("setblock 4 200 4 air strict"));

    // Without the flag the same fire breaks it, as an ordinary cushion's does.
    game.persist.raw.remove(&id);
    assert!(game.run_command("setblock 4 200 4 minecraft:fire"));
    game.cushions[0].check_interval = 100;
    game.tick_cushions();
    assert!(game.cushions.is_empty(), "unflagged, the fire breaks it");
    assert_eq!(game.dropped.len(), 1, "and drops its item");

    // A creative player's blast breaks it too, and drops nothing.
    assert!(game.run_command("setblock 4 200 4 air strict"));
    game.dropped.clear();
    assert!(game.place_cushion(&top_hit(), &named_stack()));
    let id = game.cushions[0].id;
    game.persist
        .raw
        .insert(id, Tag::compound([("Invulnerable", Tag::Byte(1))]));
    game.creative = true;
    game.combat = Default::default();
    game.combat.blast_owner = Some((1, Text::literal("Steve")));
    game.combat.blast_owner_player = true;
    game.server_explode(
        [4.5, 200.5, 4.5],
        2.0,
        super::super::explosion::BlockInteraction::Keep,
        false,
    )
    .unwrap();
    assert!(game.cushions.is_empty(), "a creative blast breaks it");
    assert!(game.dropped.is_empty(), "a creative blast drops nothing");
}

/// `Entity.checkBelowWorld`: a cushion more than 64 blocks under the level
/// floor is discarded silently on the next tick, without waiting for the
/// 100-tick check and without dropping; one on the line stays.
#[test]
#[ignore = "daily"]
fn a_cushion_below_the_world_is_discarded_without_a_drop() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.creative = true;
    assert!(game.place_cushion(&top_hit(), &named_stack()));
    // The overworld's floor is -64, so the line is -128.
    game.cushions[0].position.y = -128.0;
    game.cushions[0].pos[1] = -128;
    game.tick_cushions();
    assert_eq!(game.cushions.len(), 1, "on the line it stays");
    game.cushions[0].position.y = -128.5;
    capture();
    game.tick_cushions();
    assert!(
        game.cushions.is_empty(),
        "below the line it is gone at once"
    );
    assert_eq!(events(), [], "no game event");
    assert!(game.dropped.is_empty(), "and no drop");
}

/// `ArmorStandItem.useOn` and `CushionItem.useOn` are FAIL where the item does not fit: nothing
/// is placed and the click ends, so the off hand gets no turn. Another item passes.
#[test]
#[ignore = "daily"]
fn an_unplaceable_stand_or_cushion_fails() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let used = |game: &mut Game<'_>, item: &str| {
        let stack = ItemStack::new(item, 1);
        game.use_failed = false;
        let ended =
            game.place_armor_stand(&top_hit(), &stack) || game.place_cushion(&top_hit(), &stack);
        let placed = game.armor_stands.len() + game.cushions.len();
        (ended, game.use_failed, placed)
    };
    assert!(game.run_command("setblock 4 200 4 stone"));
    assert_eq!(used(&mut game, "minecraft:armor_stand"), (true, true, 0));
    assert_eq!(used(&mut game, "minecraft:white_cushion"), (true, true, 0));
    assert_eq!(used(&mut game, "minecraft:stick"), (false, false, 0));
    assert!(game.run_command("setblock 4 200 4 air"));
    assert_eq!(used(&mut game, "minecraft:white_cushion"), (true, false, 1));
    // The cushion is in the way of a second one.
    assert_eq!(used(&mut game, "minecraft:white_cushion"), (true, true, 1));
}

/// `ArmorStandItem.useOn` also asks `level.getEntities(null, box).isEmpty()`: any entity where
/// the stand would be is its FAIL, a dropped item and the player placing it included, but no
/// spectator.
#[test]
#[ignore = "daily"]
fn an_entity_in_the_way_refuses_the_armor_stand() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let used = |game: &mut Game<'_>| {
        game.use_failed = false;
        let stack = ItemStack::new("minecraft:armor_stand", 1);
        let ended = game.place_armor_stand(&top_hit(), &stack);
        (ended, game.use_failed, game.armor_stands.len())
    };
    let at = Vec3::new(AT[0], AT[1], AT[2]);
    let aside = Vec3::new(AT[0] + 3.0, AT[1], AT[2]);
    let player = |game: &Game<'_>, at| {
        Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap())
    };
    game.player = player(&game, aside);
    let dirt = ItemStack::new("minecraft:dirt", 1);
    game.dropped.push(horizon_client::entities::ItemEntity::new(
        7,
        dirt,
        at,
        Vec3::ZERO,
        0.0,
    ));
    assert_eq!(used(&mut game), (true, true, 0), "a dropped item");
    game.dropped.clear();
    game.player = player(&game, at);
    assert_eq!(used(&mut game), (true, true, 0), "the player");
    game.player = player(&game, aside);
    // A connected client's copy of another player is one of its mobs.
    let kind = game.res.mob_types()["minecraft:zombie"].clone();
    let mut other = horizon_client::mobs::Mob::new(8, kind, at, 0.0);
    game.mobs.push(other.clone());
    assert_eq!(used(&mut game), (true, true, 0), "another player");
    other.extra.spectator = true;
    game.mobs.clear();
    game.mobs.push(other);
    assert_eq!(used(&mut game), (true, false, 1), "only a spectator");
}

/// The same check for the kinds kept outside the entity lists: each is in the way while its
/// box meets the stand's, and only then.
#[test]
#[ignore = "daily"]
fn an_entity_outside_the_entity_lists_refuses_the_armor_stand() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let places = |game: &mut Game<'_>| {
        game.use_failed = false;
        let stack = ItemStack::new("minecraft:armor_stand", 1);
        assert!(game.place_armor_stand(&top_hit(), &stack));
        let placed = game.armor_stands.len();
        game.armor_stands.clear();
        assert_eq!(game.use_failed, placed == 0);
        placed == 1
    };
    let summoned = [
        ("evoker_fangs", "{}", 0.5),
        ("ominous_item_spawner", "{item:{id:\"stone\"}}", 0.375),
        // `AreaEffectCloud.getDimensions`: twice its radius wide.
        ("area_effect_cloud", "{Radius:2.0f,Duration:600}", 2.25),
        ("marker", "{}", 0.25),
    ];
    for (kind, tag, reach) in summoned {
        for (off, free) in [(reach - 0.01, false), (reach + 0.01, true)] {
            let x = AT[0] + off;
            let summon = format!("summon {kind} {x} {} {} {tag}", AT[1] + 0.1, AT[2]);
            assert!(game.run_command(&summon), "{summon}");
            assert_eq!(places(&mut game), free, "{kind} {off} blocks away");
            assert!(game.run_command(&format!("kill @e[type={kind}]")));
            assert!(places(&mut game), "{kind} killed");
        }
    }
    let cell = AT.map(|v| v.floor() as i32);
    game.tie_knot(cell);
    assert!(!places(&mut game), "a leash knot");
}
