use super::HolderIndex;

/// Look up `wanted` in `items` through the index, one answer per wanted id.
fn look_up(items: &[u32], wanted: &[u32]) -> Vec<Option<usize>> {
    let mut index = HolderIndex::from_ids(wanted.iter().copied());
    index.resolve(items, |&id| id);
    wanted.iter().map(|&id| index.get(id)).collect()
}

/// The index answers as `iter().find` does: the first item with the id,
/// and nothing for an id the list doesn't have.
#[test]
fn each_id_resolves_to_its_first_item_as_a_linear_search_does() {
    let items = [7, 3, 9, 12, 3];
    assert_eq!(look_up(&items, &[9, 3, 4]), vec![Some(2), Some(1), None]);
    // A wanted id named twice is one lookup, answered the same both times.
    assert_eq!(look_up(&items, &[3, 3]), vec![Some(1), Some(1)]);
}

/// More holders than the stack array holds spill into a map without
/// changing an answer, misses included.
#[test]
fn more_holders_than_the_stack_array_spill_to_a_map() {
    let count = super::HOLDER_SMALL + 32;
    let items: Vec<u32> = (0..count as u32 + 10).collect();
    let wanted: Vec<u32> = (0..count as u32).chain([999]).collect();
    let mut index = HolderIndex::from_ids(wanted.iter().copied());
    assert!(
        index.spilled.is_some(),
        "more wanted ids than the stack array holds"
    );
    index.resolve(&items, |&id| id);
    for &id in &wanted[..count] {
        assert_eq!(index.get(id), Some(id as usize), "id {id}");
    }
    assert_eq!(index.get(999), None, "an absent holder stays absent");
}
