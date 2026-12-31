//! `ListOperation.Append/Insert/ReplaceSection.apply` with `/item modify`'s lore limit of 256
//! (`SetLoreFunction` passes 256): an operation that cannot be done logs an error in vanilla and
//! gives the old list back unchanged. The expected lists are worked out from the vanilla bytecode
//! (see the pull request), not from the code under test.

use super::*;
use serde_json::json;

fn ints(range: std::ops::Range<i32>) -> Vec<Tag> {
    range.map(Tag::Int).collect()
}

#[test]
fn an_append_that_would_pass_256_entries_changes_nothing() {
    let old = ints(0..250);
    let m = json!({"mode": "append"});
    // 250 + 7 = 257 is over the limit: the old list, whole.
    assert_eq!(list_operation(&m, old.clone(), ints(1000..1007)), old);
    // 250 + 6 = 256 is exactly the limit: all of it.
    let mut full = old.clone();
    full.extend(ints(1000..1006));
    assert_eq!(list_operation(&m, old, ints(1000..1006)), full);
}

#[test]
fn an_insert_past_the_end_or_over_the_limit_changes_nothing() {
    let old = ints(0..3);
    let at = |offset| json!({"mode": "insert", "offset": offset});
    // Offset 4 is past the end of three entries.
    assert_eq!(list_operation(&at(4), old.clone(), ints(9..10)), old);
    // Offset 3 is the end: an insert there is an append.
    assert_eq!(
        list_operation(&at(3), old.clone(), ints(9..11)),
        [0, 1, 2, 9, 10].map(Tag::Int)
    );
    // Offset 1 in the middle.
    assert_eq!(
        list_operation(&at(1), old, ints(9..11)),
        [0, 9, 10, 1, 2].map(Tag::Int)
    );
    // 255 + 2 = 257 is over the limit, at any offset.
    let big = ints(0..255);
    assert_eq!(list_operation(&at(0), big.clone(), ints(9..11)), big);
}

#[test]
fn a_section_replaced_past_the_end_or_over_the_limit_changes_nothing() {
    let old = ints(0..4);
    let section = |offset, size: Option<u64>| {
        let mut m = json!({"mode": "replace_section", "offset": offset});
        if let Some(size) = size {
            m["size"] = json!(size);
        }
        m
    };
    // Offset 5 is past the end of four entries.
    assert_eq!(
        list_operation(&section(5, None), old.clone(), ints(9..10)),
        old
    );
    // Offset 4 is the end: nothing to replace, the new entries go after.
    assert_eq!(
        list_operation(&section(4, None), old.clone(), ints(9..10)),
        [0, 1, 2, 3, 9].map(Tag::Int)
    );
    // Entries 1 and 2 (size 2) become one entry.
    assert_eq!(
        list_operation(&section(1, Some(2)), old.clone(), ints(9..10)),
        [0, 9, 3].map(Tag::Int)
    );
    // No size: as many entries as the new ones.
    assert_eq!(
        list_operation(&section(0, None), ints(0..3), ints(7..9)),
        [7, 8, 2].map(Tag::Int)
    );
    // 256 entries, one replaced by two: 257 is over the limit.
    let full = ints(0..256);
    assert_eq!(
        list_operation(&section(0, Some(1)), full.clone(), ints(9..11)),
        full
    );
}

#[test]
fn replacing_everything_gives_the_new_list() {
    let m = json!({"mode": "replace_all"});
    assert_eq!(
        list_operation(&m, ints(0..3), ints(7..9)),
        [7, 8].map(Tag::Int)
    );
}
