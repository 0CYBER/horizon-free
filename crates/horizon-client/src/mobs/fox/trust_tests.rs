use super::*;

/// `Fox.addTrustedEntity`: the first free slot, then the second, and a
/// third player replaces the second (`DATA_TRUSTED_ID_0/1`).
#[test]
fn a_fox_trusts_two_players_and_the_third_replaces_the_second() {
    const A: [i32; 4] = [1, 2, 3, 4];
    const B: [i32; 4] = [5, 6, 7, 8];
    const C: [i32; 4] = [9, 10, 11, 12];
    let mut f = test_fox();
    assert!(!trusts(&f, A), "a fresh fox trusts nobody");
    add_trusted_entity(&mut f, A);
    add_trusted_entity(&mut f, B);
    assert!(trusts(&f, A) && trusts(&f, B));
    add_trusted_entity(&mut f, C);
    assert!(trusts(&f, A), "the first slot stays");
    assert!(!trusts(&f, B) && trusts(&f, C), "the second is replaced");
    assert_eq!(trusted_entities(&f).collect::<Vec<_>>(), vec![A, C]);
    clear_trusted(&mut f);
    assert_eq!(trusted_entities(&f).count(), 0);
    assert!(!trusts(&f, A));
}
