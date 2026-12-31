use super::*;
use crate::mobs::PlayerView;
use crate::mobs::world::with_test_world;

fn player_at(x: f64) -> PlayerView {
    crate::mobs::world::test_player(Vec3::new(x, 64.0, 0.5))
}

/// The (sound, volume) of 200 ambient sounds from one fox in `w`.
fn sounds(w: &MobWorld<'_>, types: &crate::mobs::MobTypes) -> Vec<(&'static str, f32)> {
    let kind = std::sync::Arc::new(types.types["minecraft:fox"].clone());
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    let mut events = Vec::new();
    for _ in 0..200 {
        play_ambient(&mut m, w, &mut events);
    }
    events
        .into_iter()
        .filter_map(|e| match e {
            MobEvent::Sound(s, _, volume, _) => Some((s, volume)),
            _ => None,
        })
        .collect()
}

/// `Fox.getAmbientSound` and `playAmbientSound`: at night with nobody
/// within 16 blocks, about one call in ten screeches at volume 2; by day,
/// in the End, or with a player near, never.
#[test]
#[ignore = "daily"]
fn a_fox_screeches_only_at_night_with_no_player_near() {
    assert!(
        with_test_world(&[], |w, types| {
            let mut night = w.clone();
            night.daylight = false;
            let alone = sounds(&night, types);
            assert_eq!(alone.len(), 200);
            let screeches: Vec<_> = alone
                .iter()
                .filter(|s| s.0 == "entity.fox.screech")
                .collect();
            assert!(!screeches.is_empty(), "no screech in 200 night calls");
            assert!(screeches.len() < 60, "{} screeches", screeches.len());
            // Played by playAmbientSound itself at volume 2...
            assert!(screeches.iter().any(|s| s.1 == 2.0));
            // ...or picked again through Mob.playAmbientSound (makeSound, volume 1).
            assert!(screeches.iter().all(|s| s.1 == 2.0 || s.1 == 1.0));
            assert!(
                alone
                    .iter()
                    .all(|s| s.0 == "entity.fox.screech" || s.0 == "entity.fox.ambient")
            );

            let by_day = sounds(w, types);
            assert!(by_day.iter().all(|s| s.0 == "entity.fox.ambient"));

            let mut end = night.clone();
            end.daylight = true;
            end.dimension_type =
                horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                    .unwrap();
            assert!(
                sounds(&end, types)
                    .iter()
                    .any(|s| s.0 == "entity.fox.screech")
            );

            let mut near = night.clone();
            near.player = Some(player_at(16.0));
            assert!(
                sounds(&near, types)
                    .iter()
                    .all(|s| s.0 == "entity.fox.ambient")
            );

            let mut far = night.clone();
            far.player = Some(player_at(18.0));
            assert!(
                sounds(&far, types)
                    .iter()
                    .any(|s| s.0 == "entity.fox.screech")
            );

            let mut spectator = night.clone();
            let mut p = player_at(2.0);
            p.spectator = true;
            spectator.player = Some(p);
            assert!(
                sounds(&spectator, types)
                    .iter()
                    .any(|s| s.0 == "entity.fox.screech")
            );
        }),
        "vanilla data is missing"
    );
}
