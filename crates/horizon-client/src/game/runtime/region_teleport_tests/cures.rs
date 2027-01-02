//! A zombie villager cured while the player who fed it is in another region (`ServerLevel.getPlayerByUUID`).
use super::*;
use horizon_client::gossip::GossipType;
use horizon_client::lan::playerdata;
use horizon_client::mobs::{Species, villager};

#[test]
#[ignore = "daily"]
fn a_cure_credits_who_started_it_from_another_region() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, _bots, y) = regions_apart(&mut resources, "cure-far", &["Alpha", "Bravo"]);
        let bravo = playerdata::uuid_ints(offline_uuid("Bravo"));
        let [x, _, z] = find(&mut game, "Alpha").unwrap().position;
        let line = format!(
            "summon zombie_villager {} {y} {z} {{PersistenceRequired:1b,ConversionTime:10,ConversionPlayer:[I;{},{},{},{}]}}",
            x + 2.0,
            bravo[0],
            bravo[1],
            bravo[2],
            bravo[3]
        );
        in_region(&mut game, "Alpha", |w| {
            assert!(w.as_console(|w| w.run_command(&line)));
        })
        .expect("Alpha's region");

        let mut gossip = Vec::new();
        until(&mut game, "the cured villager", 60, |g| {
            let cured = in_region(g, "Alpha", |w| {
                let m = (w.mobs.iter()).find(|m| m.species() == Species::Villager && !m.removed)?;
                Some(villager::ext(m)?.gossips.entries().collect::<Vec<_>>())
            });
            cured.flatten().map(|g| gossip = g).is_some()
        });
        gossip.sort_by_key(|g| g.2);
        assert_eq!(
            gossip,
            [
                (bravo, GossipType::MajorPositive, 20),
                (bravo, GossipType::MinorPositive, 25)
            ]
        );
        // Their own progress: everybody is sent the announcement.
        let earned = |g: &mut Game<'_>, name: &str| {
            in_region(g, name, |w| {
                let guests = &w.lan.as_ref().unwrap().hub.guests;
                let guest = guests.iter().find(|p| p.name == name).unwrap();
                let id = "minecraft:story/cure_zombie_villager";
                guest.advancements.has(id, "cured_zombie")
            })
            .expect(name)
        };
        until(&mut game, "Bravo's advancement", 30, |g| earned(g, "Bravo"));
        assert!(!earned(&mut game, "Alpha"), "Alpha cured nobody");
    });
}
