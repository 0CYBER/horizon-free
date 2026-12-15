//! A mob hurt by another mob saves who hurt it: `last_hurt_by_mob` (the
//! attacker's UUID) and `ticks_since_last_hurt_by_mob`, while the record is
//! younger than 100 ticks (`LivingEntity.baseTick`); a value read from saved
//! data ages the same way (tools/test_last_hurt_by_mob_parity.py measures the
//! same on vanilla 26.3).
use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

const VICTIM: &str = "00006094-0000-0000-0000-000000000001";
const A: &str = "00006094-0000-0000-0000-000000000002";
const B: &str = "00006094-0000-0000-0000-000000000003";
const ECHO: &str = "00006094-0000-0000-0000-000000000004";

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    // Entities tick once the 2 columns around their chunk are loaded
    // (`ChunkMap.prepareEntityTickingChunk`), so the chunk of the mobs has all of them.
    for x in -2..=2 {
        for z in -2..=2 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(x, z))
                .unwrap();
        }
    }
    for command in [
        "forceload add 0 0",
        "fill 0 99 0 15 99 15 stone",
        "tick freeze",
        "summon pig 4.5 100 4.5 {NoAI:1b,PersistenceRequired:1b,Health:10f,UUID:[I;24724,0,0,1]}",
        "summon cow 8.5 100 4.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,2]}",
        "summon cow 12.5 100 4.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,3]}",
        "summon pig 4.5 100 12.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,4],last_hurt_by_mob:[I;24724,0,0,2]}",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

fn step(game: &mut Game<'_>, ticks: u32) {
    for _ in 0..ticks {
        assert!(game.run_command("tick step 1"));
        game.tick_server(false).unwrap();
    }
}

/// The saved `last_hurt_by_mob` and `ticks_since_last_hurt_by_mob` of `who`.
fn saved(game: &mut Game<'_>, who: &str) -> (bool, bool, bool) {
    let has = |game: &mut Game<'_>, path: &str| {
        game.run_command(&format!("execute if data entity {who} {path}"))
    };
    let a = has(game, "{last_hurt_by_mob:[I;24724,0,0,2]}");
    let b = has(game, "{last_hurt_by_mob:[I;24724,0,0,3]}");
    let ticks = has(game, "ticks_since_last_hurt_by_mob");
    (a, b, ticks)
}

#[test]
#[ignore = "daily"]
fn a_mob_saves_the_mob_that_hurt_it_for_100_ticks() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert_eq!(
        saved(&mut game, VICTIM),
        (false, false, false),
        "no hit yet"
    );
    assert!(game.run_command(&format!("damage {VICTIM} 1 minecraft:generic")));
    assert_eq!(saved(&mut game, VICTIM), (false, false, false), "no entity");
    step(&mut game, 20);
    assert!(game.run_command(&format!("damage {VICTIM} 1 minecraft:mob_attack by {A}")));
    assert_eq!(saved(&mut game, VICTIM), (true, false, true), "hurt by A");
    assert!(game.run_command(&format!(
        "execute if data entity {VICTIM} {{ticks_since_last_hurt_by_mob:0}}"
    )));
    step(&mut game, 10);
    assert!(game.run_command(&format!(
        "execute if data entity {VICTIM} {{ticks_since_last_hurt_by_mob:10}}"
    )));
    step(&mut game, 10);
    assert!(game.run_command(&format!("damage {VICTIM} 1 minecraft:mob_attack by {B}")));
    assert_eq!(saved(&mut game, VICTIM), (false, true, true), "hurt by B");
    step(&mut game, 110);
    assert_eq!(
        saved(&mut game, VICTIM),
        (false, false, false),
        "past 100 ticks"
    );
    // A value read from the summon's data ages and ends too.
    assert_eq!(
        saved(&mut game, ECHO),
        (false, false, false),
        "the read value ended"
    );
}

// Added controls (after the frozen baseline above): the save-time projection.
use horizon_core::nbt::Tag;

fn index(game: &mut Game<'_>, uuid: &str) -> usize {
    match game.target_with_uuid(horizon_client::save::uuid_from_text(uuid).unwrap()) {
        Some(super::commands::Target::Mob(id)) => {
            game.mobs.iter().position(|m| m.id == id).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

fn fields(game: &mut Game<'_>, i: usize) -> (Option<Tag>, Option<Tag>) {
    let tag = game.mob_tree_nbt(i);
    (
        tag.get("last_hurt_by_mob").cloned(),
        tag.get("ticks_since_last_hurt_by_mob").cloned(),
    )
}

/// The saved `last_hurt_by_player` and `last_hurt_by_player_memory_time` of index `i`.
fn player_fields(game: &mut Game<'_>, i: usize) -> (Option<Tag>, Option<Tag>) {
    let tag = game.mob_tree_nbt(i);
    (
        tag.get("last_hurt_by_player").cloned(),
        tag.get("last_hurt_by_player_memory_time").cloned(),
    )
}

#[test]
#[ignore = "daily"]
fn the_saved_hurt_by_mob_follows_the_live_record_only() {
    use horizon_client::mobs::Who;
    let mut resources = None;
    let mut game = game(&mut resources);
    let victim = index(&mut game, VICTIM);
    let a_index = index(&mut game, A);
    let a = game.mobs[a_index].id;
    // No record, no raw copy: nothing.
    assert_eq!(fields(&mut game, victim), (None, None), "no record");
    // A raw copy from a stale compound, no live record and no read-back
    // reference: both keys go.
    let echo = index(&mut game, ECHO);
    game.mobs[echo].ai.last_hurt_by_ref = None;
    assert_eq!(fields(&mut game, echo), (None, None), "stale raw copy");
    // A live record of a resident mob: both keys, at 100 ticks still.
    let age = game.mobs[victim].age as i32;
    game.mobs[victim].ai.last_hurt_by = Some(Who::Mob(a));
    game.mobs[victim].ai.last_hurt_by_time = age - 100;
    assert_eq!(
        fields(&mut game, victim),
        (
            Some(Tag::IntArray(vec![24724, 0, 0, 2])),
            Some(Tag::Int(100))
        ),
        "100 ticks"
    );
    // 101 ticks: gone.
    game.mobs[victim].ai.last_hurt_by_time = age - 101;
    assert_eq!(fields(&mut game, victim), (None, None), "101 ticks");
    // An attacker that is not in the level: nothing.
    game.mobs[victim].ai.last_hurt_by_time = age;
    game.mobs[victim].ai.last_hurt_by = Some(Who::Mob(u32::MAX));
    assert_eq!(
        fields(&mut game, victim),
        (None, None),
        "unresolved attacker"
    );
    // A player: vanilla's hit sets both records, so both save — the mob
    // reference is the player's UUID, and the player reference carries the
    // memory time as it stands.
    let player = game.acting_player_uuid();
    game.mobs[victim].ai.last_hurt_by = Some(Who::Player);
    game.mobs[victim].ai.last_hurt_by_player_ref = Some(player);
    game.mobs[victim].ai.last_hurt_by_player = 37;
    assert_eq!(
        fields(&mut game, victim),
        (Some(Tag::IntArray(player.to_vec())), Some(Tag::Int(0))),
        "player attacker, mob record"
    );
    assert_eq!(
        player_fields(&mut game, victim),
        (Some(Tag::IntArray(player.to_vec())), Some(Tag::Int(37))),
        "player attacker, player record"
    );
    // The exact credit standing in the game layer (a guest's own UUID) wins
    // over the single-player reference in both records.
    let victim_id = game.mobs[victim].id;
    game.last_hurt_by_player.insert(
        victim_id,
        crate::game::combat::PlayerCredit(
            horizon_client::lan::playerdata::ints_uuid([0, 0, 0, 12345]),
        ),
    );
    assert_eq!(
        player_fields(&mut game, victim),
        (
            Some(Tag::IntArray(vec![0, 0, 0, 12345])),
            Some(Tag::Int(37))
        ),
        "exact credit wins"
    );
    assert_eq!(
        fields(&mut game, victim).0,
        Some(Tag::IntArray(vec![0, 0, 0, 12345])),
        "exact credit wins, mob record"
    );
    game.last_hurt_by_player.remove(&victim_id);
    game.mobs[victim].ai.last_hurt_by_player_ref = None;
    game.mobs[victim].ai.last_hurt_by_player = 0;
    // A dead attacker: nothing.
    game.mobs[victim].ai.last_hurt_by = Some(Who::Mob(a));
    let ai = index(&mut game, A);
    game.mobs[ai].health = 0.0;
    assert!(!game.mobs[ai].alive());
    assert_eq!(fields(&mut game, victim), (None, None), "dead attacker");
}

#[test]
#[ignore = "daily"]
fn a_loaded_hurt_by_mob_is_read_back_and_ends_after_100_ticks() {
    use horizon_client::mobs::Who;
    let mut resources = None;
    let mut game = game(&mut resources);
    let echo = index(&mut game, ECHO);
    let a_index = index(&mut game, A);
    let a = game.mobs[a_index].id;
    // Read back at once (vanilla: `last_hurt_by_mob` A, ticks 0 then 1).
    assert_eq!(
        fields(&mut game, echo),
        (Some(Tag::IntArray(vec![24724, 0, 0, 2])), Some(Tag::Int(0))),
        "read back"
    );
    step(&mut game, 1);
    let echo = index(&mut game, ECHO);
    assert_eq!(game.mobs[echo].ai.last_hurt_by, Some(Who::Mob(a)));
    assert_eq!(fields(&mut game, echo).1, Some(Tag::Int(1)));
    // `tickCount - timestamp > 100` ends it: still there after 100 ticks.
    step(&mut game, 99);
    let echo = index(&mut game, ECHO);
    assert_eq!(game.mobs[echo].ai.last_hurt_by, Some(Who::Mob(a)));
    assert_eq!(fields(&mut game, echo).1, Some(Tag::Int(100)));
    step(&mut game, 1);
    let echo = index(&mut game, ECHO);
    assert_eq!(game.mobs[echo].ai.last_hurt_by, None, "101 ticks");
    assert_eq!(fields(&mut game, echo), (None, None), "101 ticks");
}

#[test]
#[ignore = "daily"]
fn a_loaded_hurt_by_mob_of_a_dead_attacker_ends_at_the_next_tick() {
    let mut resources = None;
    let mut game = game(&mut resources);
    step(&mut game, 1);
    let echo = index(&mut game, ECHO);
    assert!(game.mobs[echo].ai.last_hurt_by.is_some(), "resolved");
    let a = index(&mut game, A);
    game.mobs[a].health = 0.0;
    step(&mut game, 1);
    let echo = index(&mut game, ECHO);
    assert_eq!(game.mobs[echo].ai.last_hurt_by, None, "dead attacker");
}

#[test]
#[ignore = "daily"]
fn a_saved_hurt_timestamp_uses_java_integer_wrapping() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let echo = index(&mut game, ECHO);
    game.mobs[echo].ai.last_hurt_by_time = (game.mobs[echo].age as i32).wrapping_sub(i32::MIN);
    step(&mut game, 1);
    let echo = index(&mut game, ECHO);
    assert!(game.mobs[echo].ai.last_hurt_by.is_some());
    assert_eq!(fields(&mut game, echo).1, Some(Tag::Int(i32::MIN + 1)));
}

#[test]
#[ignore = "daily"]
fn a_loaded_hurt_by_mob_naming_no_entity_stays_until_it_arrives() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon pig 8.5 100 12.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,5],last_hurt_by_mob:[I;24724,0,0,99],ticks_since_last_hurt_by_mob:7}"
    ));
    let ghost = index(&mut game, "00006094-0000-0000-0000-000000000005");
    let named = Some(Tag::IntArray(vec![24724, 0, 0, 99]));
    assert_eq!(fields(&mut game, ghost), (named.clone(), Some(Tag::Int(7))));
    // Nothing resolves it: no baseTick end, however long, and it keeps aging.
    step(&mut game, 200);
    let ghost = index(&mut game, "00006094-0000-0000-0000-000000000005");
    assert_eq!(game.mobs[ghost].ai.last_hurt_by, None, "not the AI's yet");
    assert_eq!(fields(&mut game, ghost), (named, Some(Tag::Int(207))));
    // The entity it names arrives: it resolves, is past 100 ticks, and ends.
    assert!(game.run_command(
        "summon pig 12.5 100 12.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,99]}"
    ));
    step(&mut game, 1);
    let ghost = index(&mut game, "00006094-0000-0000-0000-000000000005");
    assert_eq!(
        fields(&mut game, ghost),
        (None, None),
        "resolved, then ended"
    );
}

#[test]
#[ignore = "daily"]
fn a_loaded_hurt_by_mob_naming_the_mob_itself_resolves_and_ends_after_100_ticks() {
    use horizon_client::mobs::Who;
    // `EntityReference.getEntity` looks the UUID up in the level and does not
    // exclude the holder, so `baseTick` ends the record like any other.
    const SELF: &str = "00006094-0000-0000-0000-000000000006";
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon pig 8.5 100 12.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,6],last_hurt_by_mob:[I;24724,0,0,6],ticks_since_last_hurt_by_mob:3}"
    ));
    let named = Some(Tag::IntArray(vec![24724, 0, 0, 6]));
    let me = index(&mut game, SELF);
    let id = game.mobs[me].id;
    assert_eq!(fields(&mut game, me), (named.clone(), Some(Tag::Int(3))));
    step(&mut game, 1);
    let me = index(&mut game, SELF);
    assert_eq!(
        game.mobs[me].ai.last_hurt_by,
        Some(Who::Mob(id)),
        "resolved"
    );
    assert_eq!(game.mobs[me].ai.last_hurt_by_ref, None, "no bare reference");
    assert_eq!(fields(&mut game, me), (named.clone(), Some(Tag::Int(4))));
    // Aged 100 ticks: still there; one more and `baseTick` ends it.
    step(&mut game, 96);
    let me = index(&mut game, SELF);
    assert_eq!(game.mobs[me].ai.last_hurt_by, Some(Who::Mob(id)));
    assert_eq!(fields(&mut game, me), (named, Some(Tag::Int(100))));
    step(&mut game, 1);
    let me = index(&mut game, SELF);
    assert_eq!(game.mobs[me].ai.last_hurt_by, None, "101 ticks");
    assert_eq!(fields(&mut game, me), (None, None), "101 ticks");
}

/// `LivingEntity.readAdditionalSaveData` on a mob summoned with a player's
/// hurt record and an impulse context: both save back with the vanilla keys,
/// the loaded memory restores the player's credit until it runs out, and the
/// impact point outlives it (only the grace time counts down).
#[test]
#[ignore = "daily"]
fn a_loaded_player_hurt_and_impulse_context_save_back() {
    use horizon_core::geometry::Vec3;
    let mut resources = None;
    let mut game = game(&mut resources);
    let player = game.acting_player_uuid();
    assert!(game.run_command(&format!(
        "summon pig 8.5 100 12.5 {{NoAI:1b,PersistenceRequired:1b,UUID:[I;24724,0,0,7],\
         last_hurt_by_player:[I;{},{},{},{}],last_hurt_by_player_memory_time:50,\
         current_impulse_context_reset_grace_time:9,\
         current_explosion_impact_pos:[1.5d,80d,-2.5d]}}",
        player[0], player[1], player[2], player[3]
    )));
    let pig = index(&mut game, "00006094-0000-0000-0000-000000000007");
    let pig_id = game.mobs[pig].id;
    assert_eq!(
        game.mobs[pig].impulse_impact_pos,
        Some(Vec3::new(1.5, 80.0, -2.5))
    );
    assert_eq!(
        player_fields(&mut game, pig),
        (Some(Tag::IntArray(player.to_vec())), Some(Tag::Int(50))),
        "read back"
    );
    {
        let tag = game.mob_tree_nbt(pig);
        let d = |v: f64| Tag::Double(v.to_bits());
        assert_eq!(
            tag.get("current_explosion_impact_pos"),
            Some(&Tag::List(vec![d(1.5), d(80.0), d(-2.5)])),
            "impact point saved"
        );
        assert_eq!(
            tag.get("current_impulse_context_reset_grace_time"),
            Some(&Tag::Int(9))
        );
    }
    step(&mut game, 1);
    let pig = index(&mut game, "00006094-0000-0000-0000-000000000007");
    assert!(
        game.last_hurt_by_player.contains_key(&pig_id),
        "loaded credit restored"
    );
    assert_eq!(player_fields(&mut game, pig).1, Some(Tag::Int(49)), "one tick spent");
    // The memory runs out (one tick at 0 drops the reference, as vanilla's
    // `baseTick` else branch does): the player keys go and the credit with
    // them, but the impact point is still saved as loaded.
    step(&mut game, 50);
    let pig = index(&mut game, "00006094-0000-0000-0000-000000000007");
    assert_eq!(player_fields(&mut game, pig), (None, None), "memory spent");
    assert!(
        !game.last_hurt_by_player.contains_key(&pig_id),
        "credit spent"
    );
    assert_eq!(
        game.mob_tree_nbt(pig).get("current_explosion_impact_pos"),
        Some(&{
            let d = |v: f64| Tag::Double(v.to_bits());
            Tag::List(vec![d(1.5), d(80.0), d(-2.5)])
        }),
        "impact point outlives the memory"
    );
}

/// A player hit the game layer never recorded exact credit for (the mob
/// layer only saw `Who::Player`): both records save the level's single
/// player — the identity `singleplayer_uuid` names — not the offline
/// single-player UUID, which on a migrated or dedicated save names nobody.
#[test]
#[ignore = "daily"]
fn a_player_hit_without_exact_credit_saves_the_levels_player() {
    use horizon_client::mobs::Who;
    let mut resources = None;
    let mut game = game(&mut resources);
    game.level.player_uuid = Some([9, 9, 9, 9]);
    let victim = index(&mut game, VICTIM);
    let victim_id = game.mobs[victim].id;
    assert!(!game.last_hurt_by_player.contains_key(&victim_id), "no credit");
    game.mobs[victim].ai.last_hurt_by = Some(Who::Player);
    game.mobs[victim].ai.last_hurt_by_time = game.mobs[victim].age as i32;
    game.mobs[victim].ai.last_hurt_by_player_ref = None;
    game.mobs[victim].ai.last_hurt_by_player = 100;
    let level_player = Some(Tag::IntArray(vec![9, 9, 9, 9]));
    assert_eq!(fields(&mut game, victim).0, level_player, "mob record");
    assert_eq!(
        player_fields(&mut game, victim),
        (level_player, Some(Tag::Int(100))),
        "player record"
    );
    // The retained reference outlives an expired credit entry: a guest's hit
    // keeps the guest's UUID in both records, not the level's single player.
    game.mobs[victim].ai.last_hurt_by_player_ref = Some([0, 0, 0, 99]);
    let guest = Some(Tag::IntArray(vec![0, 0, 0, 99]));
    assert_eq!(fields(&mut game, victim).0, guest, "mob record: retained");
    assert_eq!(
        player_fields(&mut game, victim),
        (guest, Some(Tag::Int(100))),
        "player record: retained"
    );
}

/// A mob loaded already dead: its saved player credit is restored before
/// death processing reads its killer from the credit map, so being dead at
/// the first pass does not lose the credit.
#[test]
#[ignore = "daily"]
fn a_dead_loaded_mob_regains_its_player_credit() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let player = game.acting_player_uuid();
    assert!(game.run_command(&format!(
        "summon pig 8.5 100 12.5 {{NoAI:1b,PersistenceRequired:1b,Health:0f,UUID:[I;24724,0,0,7],\
         last_hurt_by_player:[I;{},{},{},{}],last_hurt_by_player_memory_time:50}}",
        player[0], player[1], player[2], player[3]
    )));
    let pig = index(&mut game, "00006094-0000-0000-0000-000000000007");
    assert!(!game.mobs[pig].alive(), "loaded dead");
    let pig_id = game.mobs[pig].id;
    assert!(
        !game.last_hurt_by_player.contains_key(&pig_id),
        "no credit before the restore"
    );
    game.resolve_last_hurt_by_refs();
    assert_eq!(
        game.last_hurt_by_player.get(&pig_id),
        Some(&crate::game::combat::PlayerCredit(
            horizon_client::lan::playerdata::ints_uuid(player),
        )),
        "dead mob's loaded credit restored"
    );
}

/// `NeutralMob.readPersistentAngerSaveData`: a reloaded mob angry at another
/// mob resumes chasing it — the saved `angry_at` UUID becomes the anger
/// target and the target — for the generic slice (an iron golem) and for a
/// bee's own anger alike.
#[test]
#[ignore = "daily"]
fn a_reloaded_neutral_mob_resumes_its_anger_at_a_mob() {
    use horizon_client::mobs::Who;
    const GOLEM: &str = "00006094-0000-0000-0000-000000000005";
    const BEE: &str = "00006094-0000-0000-0000-000000000006";
    let mut resources = None;
    let mut game = game(&mut resources);
    let a_index = index(&mut game, A);
    let a = game.mobs[a_index].id;
    let b_index = index(&mut game, B);
    let b = game.mobs[b_index].id;
    assert!(game.run_command(
        "summon iron_golem 6.5 100 4.5 {NoAI:0b,PersistenceRequired:1b,UUID:[I;24724,0,0,5],anger_end_time:999999L,angry_at:[I;24724,0,0,2]}"
    ));
    assert!(game.run_command(
        "summon bee 10.5 100 4.5 {PersistenceRequired:1b,UUID:[I;24724,0,0,6],anger_end_time:999999L,angry_at:[I;24724,0,0,3]}"
    ));
    let golem = index(&mut game, GOLEM);
    let bee = index(&mut game, BEE);
    assert_eq!(
        game.mobs[golem].extra.angry_at_ref,
        Some([24724, 0, 0, 2]),
        "the golem's saved target, unresolved"
    );
    assert_eq!(
        horizon_client::mobs::bee::angry_at_ref(&game.mobs[bee]),
        Some([24724, 0, 0, 3]),
        "the bee's saved target, unresolved"
    );
    step(&mut game, 1);
    let golem = index(&mut game, GOLEM);
    assert_eq!(
        game.mobs[golem].extra.angry_at,
        Some(Who::Mob(a)),
        "the golem is angry at A again"
    );
    assert_eq!(game.mobs[golem].extra.angry_at_ref, None, "resolved");
    assert_eq!(
        game.mobs[golem].ai.target,
        Some(Who::Mob(a)),
        "and chasing it: setTarget at the read"
    );
    let bee = index(&mut game, BEE);
    assert_eq!(
        horizon_client::mobs::bee::get(&game.mobs[bee]).and_then(|b| b.angry_at),
        Some(Who::Mob(b)),
        "the bee is angry at B again"
    );
    assert_eq!(
        horizon_client::mobs::bee::angry_at_ref(&game.mobs[bee]),
        None,
        "resolved"
    );
}

#[test]
#[ignore = "daily"]
fn a_mob_saves_an_armor_stand_that_hurt_it() {
    let mut resources = None;
    let mut game = game(&mut resources);
    const STAND: &str = "00006094-0000-0000-0000-000000000005";
    assert!(game.run_command(
        "summon minecraft:armor_stand 4.5 100 8.5 {NoGravity:1b,UUID:[I;24724,0,0,5]}"
    ));
    assert!(game.run_command(&format!(
        "damage {VICTIM} 1 minecraft:hot_floor by {STAND} from {STAND}"
    )));
    assert!(game.run_command(&format!(
        "execute if data entity {VICTIM} {{last_hurt_by_mob:[I;24724,0,0,5]}}"
    )));
    assert!(game.run_command(&format!(
        "execute if data entity {VICTIM} ticks_since_last_hurt_by_mob"
    )));
}
