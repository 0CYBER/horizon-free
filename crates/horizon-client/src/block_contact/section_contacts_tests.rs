use super::section_contacts;
use horizon_core::paletted::{PalettedContainer, Strategy};
use horizon_items::blocks::contact::Table;

/// A section's kept bits follow a block written into it after a scan, and a
/// new contact table (a reload) is asked again instead of reusing them.
#[test]
fn a_kept_answer_follows_a_write_and_a_new_table() {
    let fire = Table {
        id: u64::MAX - 1,
        bits: vec![0, 0b10, 0].into_boxed_slice(),
    };
    let mut blocks = PalettedContainer::new(Strategy::blocks(15), 0);
    assert_eq!(section_contacts(&blocks, &fire), 0);
    blocks.set(5, 1);
    assert_eq!(section_contacts(&blocks, &fire), 0b10);
    let reloaded = Table {
        id: u64::MAX,
        bits: vec![0, 0b100, 0].into_boxed_slice(),
    };
    assert_eq!(section_contacts(&blocks, &reloaded), 0b100);
}
