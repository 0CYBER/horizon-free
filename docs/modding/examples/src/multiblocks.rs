//! Compiled examples for the multiblock pattern validator guide.
// ANCHOR: validate_multiblock
use mod_api::{
    BlockKey, CellMatcher, Host, Legend, LevelRef, Pattern, PatternError, PatternPlacement,
};

/// Build a 3x2x3 hollow ring with a controller and two tagged hatches.
pub fn furnace_pattern(casing: BlockKey, controller: BlockKey) -> Result<Pattern, PatternError> {
    let legend = Legend::new()
        .with('C', CellMatcher::Block(casing))
        .with_role('K', CellMatcher::Block(controller), "controller")
        .with_role(
            'H',
            CellMatcher::Tag("example:furnace_hatches".into()),
            "hatch",
        )
        .with('.', CellMatcher::Air);

    Pattern::new(&[&["CCC", "CHC", "CCC"], &["CKC", "C.C", "CHC"]], &legend)
}

/// Check every horizontal rotation at `origin` and return the matched hatch positions.
pub fn find_hatches(
    pattern: &Pattern,
    level: LevelRef,
    host: &dyn Host,
    origin: [i32; 3],
) -> Option<Vec<[i32; 3]>> {
    for placement in PatternPlacement::rotations() {
        if let Some(matched) = pattern.matches_level(level, host, origin, placement) {
            return Some(matched.positions("hatch").collect());
        }
    }
    None
}
// ANCHOR_END: validate_multiblock
