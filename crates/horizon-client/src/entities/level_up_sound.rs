use super::LevelUpSound;
#[test]
fn players_have_independent_ages_and_cooldowns() {
    let mut a = LevelUpSound::default();
    let mut b = LevelUpSound::default();
    for _ in 0..100 {
        a.tick();
        b.tick();
    }
    assert_eq!(a.give_levels(1, 5), None);
    a.tick();
    b.tick();
    assert_eq!(a.give_levels(1, 5), Some(0.125));
    assert_eq!(b.give_levels(1, 10), Some(0.25));
    assert_eq!(a.give_levels(1, 10), None);
    for _ in 0..100 {
        a.tick();
    }
    assert_eq!(a.give_levels(1, 30), None);
    a.tick();
    assert_eq!(a.give_levels(1, 30), Some(0.75));
    let mut respawned = LevelUpSound::default();
    assert_eq!(respawned.give_levels(1, 35), None);
    for _ in 0..101 {
        respawned.tick();
    }
    assert_eq!(respawned.give_levels(-1, 35), None);
    assert_eq!(respawned.give_levels(1, 34), None);
    assert_eq!(respawned.give_levels(1, 35), Some(0.75));
}
