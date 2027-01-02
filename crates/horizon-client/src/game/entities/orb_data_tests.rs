//! `/data merge entity <orb> {Age:42s}`: `EntityDataAccessor.setData` keeps
//! the UUID around `Entity.load`, and `ExperienceOrb.readAdditionalSaveData`
//! reads the new `Age` into the same live orb
//! (tools/test_orb_data_parity.py measures the same on vanilla 26.3).
use super::*;
use horizon_core::nbt::{Tag, parse_snbt};
use std::sync::Arc;

const ORB: &str = "00000009-0000-0000-0000-000000000001";

fn game(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        test(game);
    });
}

/// Runs `command`: whether it succeeded and what it said first.
fn run(game: &mut Game<'_>, command: &str) -> (bool, Option<String>) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (ok, said.first().map(horizon_client::text::Text::plain))
}

#[test]
#[ignore = "daily"]
fn a_merged_age_reaches_the_same_live_orb() {
    game(|game| {
        let saved = parse_snbt(
            "{Pos:[4.5d,100d,4.5d],Motion:[0d,0d,0d],NoGravity:1b,Value:3s,Age:0s,Health:5s,\
         Count:1,UUID:[I;9,0,0,1],Tags:[\"h009\"]}",
        )
        .unwrap()
        .0;
        game.load_orb(saved, Some([9, 0, 0, 1]));
        assert_eq!(game.orbs.len(), 1);
        // The live state a reload would lose: its id, join and tick count.
        game.orbs[0].ticks = 17;
        let (id, join) = (game.orbs[0].id, game.orbs[0].join);
        let modified = Some("Modified entity data of Experience Orb".to_owned());
        assert_eq!(
            run(game, &format!("data merge entity {ORB} {{Age:42s}}")),
            (true, modified.clone())
        );
        assert_eq!(game.orbs.len(), 1, "the same orb, no second one");
        let o = &game.orbs[0];
        assert_eq!((o.id, o.join, o.ticks), (id, join, 17), "the same live orb");
        assert_eq!((o.age, o.value, o.count, o.health), (42, 3, 1, 5));
        assert_eq!(game.persist.uuids.get(&id), Some(&[9, 0, 0, 1]));
        assert!(
            run(
                game,
                &format!("execute if data entity {ORB} {{Age:42s,Tags:[\"h009\"]}}")
            )
            .0
        );
        // Nothing to change: the same failure as before.
        assert_eq!(
            run(game, &format!("data merge entity {ORB} {{Age:42s}}")),
            (
                false,
                Some(
                    "Nothing changed. The specified properties already have these values"
                        .to_owned()
                )
            )
        );
        // The UUID stays the orb's own.
        assert_eq!(
            run(
                game,
                &format!("data merge entity {ORB} {{UUID:[I;1,2,3,4]}}")
            ),
            (true, modified)
        );
        assert_eq!(game.persist.uuids.get(&id), Some(&[9, 0, 0, 1]));
        let tag = game.command_target_nbt(commands::Target::Orb(id)).unwrap();
        assert_eq!(tag.get("UUID"), Some(&Tag::IntArray(vec![9, 0, 0, 1])));
        assert_eq!(game.orbs[0].id, id);
    });
}

/// Loads an orb from `snbt` with the UUID `[9, 0, 0, n]`; returns its id.
fn load(game: &mut Game<'_>, snbt: &str, n: i32) -> u32 {
    game.load_orb(parse_snbt(snbt).unwrap().0, Some([9, 0, 0, n]));
    game.orbs.last().unwrap().id
}
fn orb<'a>(game: &'a Game<'_>, id: u32) -> &'a horizon_client::entities::ExperienceOrb {
    game.orbs.iter().find(|o| o.id == id).unwrap()
}

/// Added controls (after the baseline): the merge changes only what the
/// saved compound says, on the same orb; the edited compound replaces a
/// stale one; and the portal cooldown is read while a live portal process
/// stays.
#[test]
#[ignore = "daily"]
fn the_merge_keeps_the_live_orb_and_its_portal_process() {
    use horizon_client::nether_portal::{PortalState, Process};
    game(|game| {
        // No Tags, so no raw compound; a moving orb with a rotation.
        let id = load(
            game,
            "{Pos:[4.5d,100d,4.5d],Motion:[0.1d,0d,0d],Rotation:[30f,10f],Value:3s,Age:0s,\
         Health:5s,Count:2}",
            1,
        );
        assert!(!game.persist.raw.contains_key(&id), "no raw compound yet");
        game.orbs.iter_mut().find(|o| o.id == id).unwrap().ticks = 17;
        let join = orb(game, id).join;
        assert!(run(game, &format!("data merge entity {ORB} {{Age:42s}}")).0);
        let o = orb(game, id);
        assert_eq!(
            (o.id, o.join, o.ticks, o.count, o.age),
            (id, join, 17, 2, 42)
        );
        assert_eq!(
            (o.velocity.x, o.rotation, o.no_gravity),
            (0.1, [30.0, 10.0], false)
        );
        assert_eq!(game.orbs.len(), 1);
        // A merge that moves it changes the same orb.
        assert!(
            run(
                game,
                &format!("data merge entity {ORB} {{Motion:[0d,0.2d,0d],NoGravity:1b}}")
            )
            .0
        );
        let o = orb(game, id);
        assert_eq!(
            (o.id, o.velocity.y, o.velocity.x, o.no_gravity, o.age),
            (id, 0.2, 0.0, true, 42)
        );
        // A stale raw compound gives way to the edited one.
        game.persist
            .raw
            .insert(id, parse_snbt("{Age:7s,Tags:[\"old\"]}").unwrap().0);
        assert!(
            run(
                game,
                &format!("data merge entity {ORB} {{Age:44s,Tags:[\"new\"]}}")
            )
            .0
        );
        assert_eq!(orb(game, id).age, 44);
        assert!(
            run(
                game,
                &format!("execute if data entity {ORB} {{Age:44s,Tags:[\"new\"]}}")
            )
            .0
        );
        assert!(
            !run(
                game,
                &format!("execute if data entity {ORB} {{Tags:[\"old\"]}}")
            )
            .0
        );
        // A live portal process stays; the cooldown is read, 0 when it is 0.
        let process = Process {
            entry: horizon_core::position::BlockPos::new(1, 2, 3),
            time: 5,
            inside: true,
        };
        game.portals.level.entities.insert(
            id,
            PortalState {
                cooldown: 300,
                process: Some(process),
            },
        );
        assert!(
            run(
                game,
                &format!("data merge entity {ORB} {{Age:45s,PortalCooldown:0}}")
            )
            .0
        );
        let state = game.portals.level.entities.get(&id).unwrap();
        let kept = state.process.map(|p| (p.entry, p.time, p.inside));
        assert_eq!(
            (state.cooldown, kept),
            (0, Some((process.entry, process.time, process.inside)))
        );
        // An orb with no portal state gets the saved positive cooldown.
        let other = load(
            game,
            "{Pos:[8.5d,100d,8.5d],Value:1s,Age:0s,Health:5s,Count:1}",
            2,
        );
        assert!(!game.portals.level.entities.contains_key(&other));
        assert!(
            run(
                game,
                "data merge entity 00000009-0000-0000-0000-000000000002 {PortalCooldown:120}"
            )
            .0
        );
        let state = game.portals.level.entities.get(&other).unwrap();
        assert_eq!((state.cooldown, state.process.is_none()), (120, true));
        assert_eq!(game.orbs.len(), 2);
    });
}

/// #16909: an orb and an arrow loaded with `TicksFrozen:60` keep it
/// (`Entity.saveWithoutId` writes it while positive; only a `LivingEntity`
/// thaws), and a loaded 0 is not written.
#[test]
#[ignore = "daily"]
fn a_loaded_ticks_frozen_is_kept_by_an_orb_and_an_arrow() {
    game(|game| {
        let orb = load(
            game,
            "{Pos:[4.5d,100d,4.5d],Value:1s,Age:0s,Health:5s,Count:1,TicksFrozen:60}",
            3,
        );
        let tag = game.command_target_nbt(commands::Target::Orb(orb)).unwrap();
        assert_eq!(tag.get("TicksFrozen"), Some(&Tag::Int(60)));
        let tag =
            parse_snbt("{Pos:[4.5d,100d,4.5d],Motion:[0d,0d,0d],Rotation:[0f,0f],TicksFrozen:60}")
                .unwrap()
                .0;
        game.load_listed("minecraft:arrow", Some([9, 0, 0, 4]), None, tag)
            .unwrap();
        let arrow = game.next_entity;
        let tag = game
            .command_target_nbt(commands::Target::Projectile(arrow))
            .unwrap();
        assert_eq!(tag.get("TicksFrozen"), Some(&Tag::Int(60)));
        let cold = load(
            game,
            "{Pos:[5.5d,100d,5.5d],Value:1s,Age:0s,Health:5s,Count:1,TicksFrozen:0}",
            4,
        );
        let tag = game
            .command_target_nbt(commands::Target::Orb(cold))
            .unwrap();
        assert_eq!(tag.get("TicksFrozen"), None);
        let short = load(
            game,
            "{Pos:[6.5d,100d,6.5d],Value:1s,Age:0s,Health:5s,Count:1,TicksFrozen:60s}",
            5,
        );
        let tag = game
            .command_target_nbt(commands::Target::Orb(short))
            .unwrap();
        assert_eq!(
            tag.get("TicksFrozen"),
            Some(&Tag::Int(60)),
            "saved as an int"
        );
    });
}

/// #16909: an orb and an arrow summoned with `PortalCooldown:250` save it back
/// as 250 (`Entity.saveWithoutId` writes the live countdown).
#[test]
#[ignore = "daily"]
fn a_summoned_portal_cooldown_is_saved_for_an_orb_and_an_arrow() {
    game(|game| {
        let orb = load(
            game,
            "{Pos:[4.5d,100d,4.5d],Value:1s,Age:0s,Health:5s,Count:1,PortalCooldown:250}",
            3,
        );
        let tag = game.command_target_nbt(commands::Target::Orb(orb)).unwrap();
        assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(250)));
        let tag = parse_snbt(
            "{Pos:[4.5d,100d,4.5d],Motion:[0d,0d,0d],Rotation:[0f,0f],PortalCooldown:250}",
        )
        .unwrap()
        .0;
        game.load_listed("minecraft:arrow", Some([9, 0, 0, 4]), None, tag)
            .unwrap();
        let arrow = game.next_entity;
        let tag = game
            .command_target_nbt(commands::Target::Projectile(arrow))
            .unwrap();
        assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(250)));
        // A merged cooldown survives the read path, which writes the live value.
        assert!(
            run(
                game,
                "data merge entity 00000009-0000-0000-0000-000000000004 {PortalCooldown:120}"
            )
            .0
        );
        let tag = game
            .command_target_nbt(commands::Target::Projectile(arrow))
            .unwrap();
        assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(120)));
        // The chunk save writes the live cooldown for both as well.
        let keys = std::collections::HashSet::from([(0, 0)]);
        let index = game.orbs.iter().position(|o| o.id == orb).unwrap();
        let (_, saved) = game.save_orb(index, &keys).unwrap();
        assert_eq!(saved.get("PortalCooldown"), Some(&Tag::Int(250)));
        let index = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id == arrow)
            .unwrap();
        let (_, saved) = game.save_projectile(index, &keys).unwrap();
        assert_eq!(saved.get("PortalCooldown"), Some(&Tag::Int(120)));
    });
}

/// Entity's two UUID longs precede ExperienceOrb's yaw and three velocity draws.
#[test]
#[ignore = "daily"]
fn awarded_orb_has_its_constructor_uuid_before_the_first_tick() {
    use horizon_client::{
        entity_nbt::uuid, lan::playerdata::uuid_ints, random_source::repeat_seeds,
    };

    game(|game| {
        game.tickets.update(None);
        // 26.4.1 LegacyRandomSource seeded by the first clock-free uniquifier.
        let expected = uuid_ints(0xe96869c4_48d34f4e_9f51a938_3a58c3da);
        repeat_seeds(0, || game.spawn_orbs([4.5, 100.0, 4.5], 1));
        let orb = &game.orbs[0];
        assert_eq!(game.persist.uuid_of(orb.id), Some(expected));
        assert_eq!(orb.rotation, [f32::from_bits(0x42b64ce4), 0.0]);
        assert_eq!(
            [orb.velocity.x, orb.velocity.y, orb.velocity.z],
            [
                -0.10744162970509602,
                0.21074338216749702,
                -0.14879154250100823
            ]
        );
        #[cfg(feature = "state-digest")]
        {
            game.state_dispatch = Some(Default::default());
        }
        game.begin_ordered_ticks();
        game.finish_ordered_ticks().unwrap();
        #[cfg(feature = "state-digest")]
        assert_eq!(
            serde_json::Value::Array(game.state_dispatch.take().unwrap().into_inner()),
            serde_json::json!([{
                "type":"minecraft:experience_orb",
                "uuid":"e96869c4-48d3-4f4e-9f51-a9383a58c3da",
                "passenger":false
            }])
        );
        let keys = [(0, 0)].into_iter().collect();
        assert_eq!(uuid(&game.save_orb(0, &keys).unwrap().1), Some(expected));
    });
}

#[test]
#[ignore = "daily"]
fn orb_summon_and_reload_each_take_one_uuid_stream() {
    use horizon_client::{lan::playerdata::uuid_ints, random_source::repeat_seeds};

    game(|game| {
        repeat_seeds(0, || {
            assert!(game.run_command("summon experience_orb 2.5 100 4.5 {UUID:[I;9,0,0,1]}"));
            let id = game.orbs[0].id;
            assert_eq!(game.persist.uuid_of(id), Some([9, 0, 0, 1]));
            let keys = [(0, 0)].into_iter().collect();
            let (_, saved) = game.save_orb(0, &keys).unwrap();
            game.orbs.remove(0);
            game.forget_entity(id);
            game.load_orb(saved, Some([9, 0, 0, 1]));
            assert_eq!(game.persist.uuid_of(game.orbs[0].id), Some([9, 0, 0, 1]));
            assert!(game.run_command("summon experience_orb 6.5 100 4.5"));
            assert_eq!(
                game.persist.uuid_of(game.orbs[1].id),
                Some(uuid_ints(0xd52ca999_6b4f441f_bbeae9d1_28e4f407))
            );
            assert!(game.run_command("summon experience_orb 8.5 100 4.5 {Value:3s}"));
            assert_eq!(
                game.persist.uuid_of(game.orbs[2].id),
                Some(uuid_ints(0xe9ce7730_3ab64fcf_9c87dd12_9ff57144))
            );
        });
    });
}

/// `new ExperienceOrb(level, pos, roughly, value)` gives the orb a random yaw
/// (`setYRot(random.nextFloat() * 360)`) and leaves its pitch at 0.
#[test]
#[ignore = "daily"]
fn a_dropped_orb_faces_a_random_way() {
    game(|game| {
        // Enough that all of them landing in one half circle is out of the question.
        for _ in 0..64 {
            game.add_orb([4.5, 100.0, 4.5], 1);
        }
        let turns: Vec<[f32; 2]> = game.orbs.iter().map(|o| o.rotation).collect();
        assert_eq!(turns.len(), 64);
        assert!(
            turns
                .iter()
                .all(|&[y, x]| (0.0..360.0).contains(&y) && x == 0.0),
            "{turns:?}"
        );
        assert!(turns.iter().any(|t| t[0] < 180.0), "{turns:?}");
        assert!(turns.iter().any(|t| t[0] > 180.0), "{turns:?}");
    });
}

/// A guest's copy of the orb faces the way the spawn packet says.
#[test]
#[ignore = "daily"]
fn a_remote_orb_keeps_the_spawn_rotation() {
    game(|game| {
        game.spawn_entity(
            40,
            40,
            "minecraft:experience_orb",
            [4.5, 100.0, 4.5],
            [90.0, 0.0, 0.0],
        );
        assert_eq!(game.orbs.last().expect("an orb").rotation, [90.0, 0.0]);
    });
}

/// `ExperienceOrb.hurtServer` from `/damage`: the hit comes off the health, and an orb at 0 or
/// below leaves the level with its scores. An `Invulnerable` one refuses what does not bypass it.
/// (`tools/command_exec_groups/orb_command_damage.py` measures the same on vanilla.)
#[test]
#[ignore = "daily"]
fn a_damage_command_wears_an_orb_down() {
    game(|game| {
        let id = load(game, "{Pos:[4.5d,100d,4.5d],Value:3s,Health:5s}", 1);
        assert!(run(game, "scoreboard objectives add hurt dummy").0);
        assert!(run(game, &format!("scoreboard players set {ORB} hurt 7")).0);
        let said = |amount: &str| Some(format!("Applied {amount} damage to Experience Orb"));
        assert_eq!(run(game, &format!("damage {ORB} 1.5")), (true, said("1.5")));
        assert_eq!(orb(game, id).health, 3);
        assert_eq!(run(game, &format!("damage {ORB} 3")), (true, said("3.0")));
        assert!(game.orbs.is_empty());
        assert!(!run(game, &format!("scoreboard players get {ORB} hurt")).0);

        let id = load(
            game,
            "{Pos:[4.5d,100d,4.5d],Value:3s,Health:5s,Invulnerable:1b}",
            1,
        );
        assert!(!run(game, &format!("damage {ORB} 5")).0);
        assert_eq!(orb(game, id).health, 5);
        assert!(run(game, &format!("damage {ORB} 1 minecraft:out_of_world")).0);
        assert_eq!(orb(game, id).health, 4);
    });
}

/// What a mod hears of each dismount: the rider, the vehicle, its kind, and whether
/// the vehicle can still be found.
type Dismounts = Arc<std::sync::Mutex<Vec<(u32, u32, String, bool)>>>;

struct HearDismounts(Dismounts);
#[mod_api::__subscriptions]
impl mod_api::Hooks for HearDismounts {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting {
            let found = host.entity(event.vehicle).is_some();
            self.0.lock().unwrap().push((
                event.entity,
                event.vehicle,
                event.vehicle_kind.into(),
                found,
            ));
        }
        mod_api::Flow::Continue
    }
}

/// `Entity.setRemoved` of an orb that `/damage` destroys: a mod hears that its riders got off an
/// experience orb, which is already gone for lookups.
#[test]
#[ignore = "daily"]
fn riders_of_a_destroyed_orb_leave_an_experience_orb() {
    let heard = Dismounts::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "hear_dismounts",
        Box::new(HearDismounts(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        for rider in ["minecraft:pig", "minecraft:armor_stand"] {
            game(|game| {
                game.options.dedicated = Some(Vec::new());
                let orb = load(game, "{Pos:[4.5d,100d,4.5d],Value:3s,Health:5s}", 1);
                assert!(
                    run(
                        game,
                        &format!("summon {rider} 4.5 100 4.5 {{Tags:[\"up\"],NoGravity:1b}}")
                    )
                    .0
                );
                let up = "@e[tag=up,limit=1]";
                assert!(run(game, &format!("ride {up} mount {ORB}")).0);
                let id = match rider {
                    "minecraft:pig" => game.mobs.iter().next().unwrap().id,
                    _ => game.armor_stands.iter().next().unwrap().id,
                };
                assert!(run(game, &format!("damage {ORB} 5")).0);
                assert!(game.orbs.is_empty());
                let vehicle = match rider {
                    "minecraft:pig" => game.mobs.iter().next().unwrap().extra.mount,
                    _ => game.armor_stands.iter().next().unwrap().vehicle,
                };
                assert_eq!(vehicle, None, "{rider}");
                assert_eq!(
                    std::mem::take(&mut *heard.lock().unwrap()),
                    [(id, orb, "minecraft:experience_orb".to_owned(), false)],
                    "{rider}"
                );
            });
        }
    });
}
