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
