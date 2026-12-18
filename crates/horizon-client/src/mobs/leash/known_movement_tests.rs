//! `Leashable.getHolderMovement` / `Entity.getKnownMovement` tests for the
//! leash elastic, split out of `leash.rs` (its known-movement daily tests).
use super::*;

/// `Leashable.getHolderMovement` of a mob holder: a NoAI holder
/// contributes no movement, and a player-controlled mount its driver's
/// (`Entity.getKnownMovement`), never its own delta movement; a plain
/// holder keeps its delta movement.
#[test]
#[ignore = "daily"]
fn a_noai_or_ridden_holder_contributes_its_known_movement() {
    let ran = crate::mobs::world::with_test_world(&[], |world, types| {
        let new = |id, kind: &str, velocity| {
            let mut m = Mob::new(
                id,
                std::sync::Arc::new(types.types[&format!("minecraft:{kind}")].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.velocity = velocity;
            m
        };
        // NoAI holder: zero, whatever its delta movement.
        let mut holder = new(2, "cow", Vec3::new(1.0, 2.0, 3.0));
        holder.no_ai = true;
        let others = [holder.seen(None, &crate::items::Items::empty())];
        let mut w = world.clone();
        w.others = &others;
        assert_eq!(
            holder_state(&w, Holder::Mob(2)).unwrap().velocity,
            Vec3::ZERO,
            "NoAI holder"
        );
        // Plain holder awake: its delta movement.
        let plain = new(2, "cow", Vec3::new(1.0, 2.0, 3.0));
        let others = [plain.seen(None, &crate::items::Items::empty())];
        w.others = &others;
        assert_eq!(
            holder_state(&w, Holder::Mob(2)).unwrap().velocity,
            Vec3::new(1.0, 2.0, 3.0),
            "awake holder"
        );
        // Player-controlled mount: the driver's movement, not the horse's.
        // Saddled with a rider on it, as `equine::controlled` asks.
        let mut horse = new(2, "horse", Vec3::new(1.0, 0.0, 0.0));
        horse.extra.set_saddled(true);
        horse.rider = Some(crate::mobs::equine::Rider::default());
        let others = [horse.seen(None, &crate::items::Items::empty())];
        w.others = &others;
        let mut rider = crate::mobs::world::test_player(Vec3::new(0.5, 64.0, 0.5));
        rider.velocity = Vec3::new(0.4, 0.0, -0.2);
        rider.riding_vehicle = Some(2);
        w.player = Some(rider);
        assert_eq!(
            holder_state(&w, Holder::Mob(2)).unwrap().velocity,
            Vec3::new(0.4, 0.0, -0.2),
            "ridden mount holder"
        );
        // The same horse unsaddled: its passenger cannot steer it, so the
        // holder keeps its own delta movement even with a player aboard.
        let mut lame = new(2, "horse", Vec3::new(1.0, 0.0, 0.0));
        lame.rider = Some(crate::mobs::equine::Rider::default());
        let others = [lame.seen(None, &crate::items::Items::empty())];
        w.others = &others;
        assert_eq!(
            holder_state(&w, Holder::Mob(2)).unwrap().velocity,
            Vec3::new(1.0, 0.0, 0.0),
            "unsaddled ridden holder"
        );
        // A bystander is the selected player and the rider is another:
        // the holder's rider is still found among every player.
        let mut saddled = new(2, "horse", Vec3::new(1.0, 0.0, 0.0));
        saddled.extra.set_saddled(true);
        saddled.rider = Some(crate::mobs::equine::Rider::default());
        let others = [saddled.seen(None, &crate::items::Items::empty())];
        w.others = &others;
        let bystander = crate::mobs::world::test_player(Vec3::new(2.5, 64.0, 0.5));
        let mut rider = crate::mobs::world::test_player(Vec3::new(0.5, 64.0, 0.5));
        rider.velocity = Vec3::new(0.4, 0.0, -0.2);
        rider.riding_vehicle = Some(2);
        let selection = crate::mobs::player_selection::PlayerSelection::new(
            vec![
                crate::mobs::player_selection::TickPlayer {
                    entity_id: 10,
                    connection: None,
                    view: bystander.clone(),
                },
                crate::mobs::player_selection::TickPlayer {
                    entity_id: 11,
                    connection: Some(1),
                    view: rider,
                },
            ],
            Some(10),
        )
        .unwrap();
        w.player = Some(bystander);
        w.player_selection = Some(&selection);
        assert_eq!(
            holder_state(&w, Holder::Mob(2)).unwrap().velocity,
            Vec3::new(0.4, 0.0, -0.2),
            "rider found while a bystander is selected"
        );
        w.player_selection = None;
    });
    assert!(ran, "vanilla data is missing");
}

/// `Entity.getKnownMovement` of the leashee: a ridden mount leashed to a
/// still holder takes the relative-velocity term from its controlling
/// player's movement, not from its own delta movement.
#[test]
#[ignore = "daily"]
fn a_ridden_leashee_pulls_with_its_controlling_players_movement() {
    let ran = crate::mobs::world::with_test_world(&[], |world, types| {
        let new = |id, kind: &str, position, yaw| {
            Mob::new(
                id,
                std::sync::Arc::new(types.types[&format!("minecraft:{kind}")].clone()),
                position,
                yaw,
            )
        };
        let holder = new(2, "cow", Vec3::new(0.5, 104.0, 0.5), 30.0);
        let others = [holder.seen(None, &crate::items::Items::empty())];
        let mut w = world.clone();
        w.others = &others;
        let driven = |w: &MobWorld, movement: Option<Vec3>| {
            let mut leashee = new(1, "cow", Vec3::new(-7.5, 100.0, -4.5), 90.0);
            leashee.extra.leash = Some(Holder::Mob(2));
            let mut w = w.clone();
            w.controlling_player_movement = movement;
            let mut events = Vec::new();
            tick(&mut leashee, &w, &mut events);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, MobEvent::LeashBreak { .. })),
                "the lead stays on"
            );
            leashee.velocity
        };
        let own = driven(&w, None);
        let controlled = driven(&w, Some(Vec3::new(0.5, 0.2, 0.0)));
        // Same elastic force either way (both motions damp it alike); only
        // the relative-velocity term moves: -known * 0.11 per axis.
        assert!(
            (controlled.x - (own.x - 0.5 * 0.11)).abs() < 1.0e-12,
            "{} vs {}",
            controlled.x,
            own.x
        );
        assert!(
            (controlled.y - (own.y - 0.2 * 0.11)).abs() < 1.0e-12,
            "{} vs {}",
            controlled.y,
            own.y
        );
        assert_eq!(controlled.z, own.z);
    });
    assert!(ran, "vanilla data is missing");
}
