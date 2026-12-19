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

// ANCHOR: find_cuboid
/// A tank between 3×3×3 and 18×18×18: a casing frame, tagged faces (casing, glass or
/// valves) and air inside.
pub fn tank_pattern(casing: BlockKey) -> Result<mod_api::CuboidPattern, mod_api::CuboidError> {
    mod_api::CuboidPattern::new(
        [3, 3, 3],
        [18, 18, 18],
        CellMatcher::Block(casing),
        CellMatcher::Tag("example:tank_faces".into()),
        CellMatcher::Air,
    )
}

/// The valves of the tank that `clicked`, one of its frame or face blocks, belongs to,
/// or `None` while the tank isn't whole.
pub fn tank_valves(
    pattern: &mod_api::CuboidPattern,
    level: LevelRef,
    host: &dyn Host,
    clicked: [i32; 3],
    valve: BlockKey,
) -> Option<Vec<[i32; 3]>> {
    let tank = pattern.find_level(level, host, clicked)?;
    Some(
        tank.positions_matching_level(host, &CellMatcher::Block(valve))
            .collect(),
    )
}
// ANCHOR_END: find_cuboid
