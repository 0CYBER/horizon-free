use super::*;

/// `Fox.FoxBreedGoal.breed`: the baby trusts both players who fed the
/// parents into love, and one of them only once when it is the same.
#[test]
fn a_baby_fox_trusts_both_players_who_fed_its_parents() {
    const A: [i32; 4] = [1, 2, 3, 4];
    const B: [i32; 4] = [5, 6, 7, 8];
    let mut baby = test_fox();
    trust_breeders(&mut baby, Some(A), Some(B));
    assert_eq!(trusted_entities(&baby).collect::<Vec<_>>(), vec![A, B]);
    let mut same = test_fox();
    trust_breeders(&mut same, Some(A), Some(A));
    assert_eq!(trusted_entities(&same).collect::<Vec<_>>(), vec![A]);
    let mut one = test_fox();
    trust_breeders(&mut one, Some(A), None);
    assert_eq!(trusted_entities(&one).collect::<Vec<_>>(), vec![A]);
    let mut none = test_fox();
    trust_breeders(&mut none, None, None);
    assert_eq!(trusted_entities(&none).count(), 0);
}

#[test]
fn a_players_presence_only_alerts_foxes_that_do_not_trust_them() {
    use crate::mobs::world::test_player;

    let mut first = test_player(Vec3::new(1.0, 0.0, 0.0));
    first.uuid = [1, 2, 3, 4];
    let mut second = test_player(Vec3::new(2.0, 0.0, 0.0));
    second.uuid = [5, 6, 7, 8];
    let mut stranger = test_player(Vec3::new(3.0, 0.0, 0.0));
    stranger.uuid = [1, 2, 3, 5];
    let mut fox = test_fox();
    trust_breeders(&mut fox, Some(first.uuid), Some(second.uuid));

    let alerts = |players: &[&crate::mobs::PlayerView]| {
        alertable_players(&fox, false, players.iter().copied(), |_| 1.0)
    };
    assert!(!alerts(&[&first, &second]));
    assert!(alerts(&[&first, &stranger]));
    assert!(alerts(&[&stranger, &second]));
    let distant = [&stranger].into_iter();
    assert!(!alertable_players(&fox, false, distant, |_| 0.0));
    stranger.sneaking = true;
    assert!(!alerts(&[&stranger]));
    stranger.sneaking = false;
    stranger.sleeping = true;
    assert!(!alerts(&[&stranger]));
    stranger.sleeping = false;
    // A survival player can have the ability without the entity flag.
    stranger.invulnerable = true;
    assert!(!alerts(&[&stranger]));
    assert!(alerts(&[&test_player(Vec3::new(12.0, 0.0, 0.0))]));
    assert!(!alerts(&[&test_player(Vec3::new(12.1, 0.0, 0.0))]));
    // The player's head enters the inflated box even with their feet below it.
    assert!(alerts(&[&test_player(Vec3::new(0.0, -7.0, 0.0))]));
    assert!(!alerts(&[&test_player(Vec3::new(0.0, -8.0, 0.0))]));
    let nearby = |fox: &Mob, uuid, peaceful| {
        let mut player = test_player(Vec3::new(1.0, 0.0, 0.0));
        player.uuid = uuid;
        alertable_players(fox, peaceful, [&player].into_iter(), |_| 1.0)
    };
    for (name, uuid) in [
        ("stranger", stranger.uuid),
        ("first", first.uuid),
        ("second", second.uuid),
    ] {
        let alert = nearby(&fox, uuid, false);
        println!("FOX_ALERT {name} {alert}");
        assert_eq!(alert, name == "stranger");
    }
    clear_trusted(&mut fox);
    let cleared = nearby(&fox, first.uuid, false);
    println!("FOX_ALERT cleared {cleared}");
    assert!(cleared);
    let peaceful = nearby(&fox, first.uuid, true);
    println!("FOX_ALERT peaceful {peaceful}");
    assert!(!peaceful);
}
