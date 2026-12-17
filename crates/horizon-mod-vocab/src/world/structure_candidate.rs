//! Native selectors for the candidate of an opted-in random-spread structure set.
use std::sync::Arc;

/// How vanilla draws the X and Z offsets in a random-spread cell.
// no wire: consumed only by a native structure candidate selector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum StructureSpreadType {
    /// Draw one uniform offset per axis.
    #[default]
    Linear,
    /// Average two uniform offsets per axis.
    Triangular,
}

/// The one candidate of the placement cell, before the normal structure checks.
// no wire: returned only by a native structure candidate selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StructureCandidate {
    /// Use vanilla's random draw.
    Vanilla,
    /// Try this absolute chunk position instead. If it is outside this cell's
    /// allowed spread window, use vanilla's random draw instead.
    Chunk(crate::ChunkPos),
    /// Leave this cell without a candidate, including for exclusion checks.
    Skip,
}

/// The inputs to a structure candidate decision. No live world or registry handles are available.
// no wire: borrows the active generation state's identifiers in a native-only callback.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct StructureCell<'a> {
    /// The generating side: always the logical server, including in singleplayer.
    pub side: crate::LoopSide,
    /// The active level's namespaced id, not its dimension type.
    pub level: &'a str,
    /// The active level stem's generator type, such as `minecraft:noise` or `mymod:painted`.
    pub generator: &'a str,
    /// The id of the actual structure set from the world's resolved data, not a structure id.
    pub structure_set: &'a str,
    /// The world's seed.
    pub seed: i64,
    /// The signed cell indices [X, Z], using floor division of chunk coordinates by `spacing`.
    pub cell: [i32; 2],
    /// The width of a placement cell, in chunks.
    pub spacing: i32,
    /// The excluded margin at the high end of each cell axis, in chunks.
    pub separation: i32,
    /// How vanilla draws its offsets within the cell.
    pub spread: StructureSpreadType,
    /// The placement salt used to seed vanilla's draw.
    pub salt: i32,
}

/// The inputs the game hands to [`StructureCell::new`].
// no wire: handed from the game to the constructor in-process; never serialized.
// exhaustive: the game builds it by struct literal with every field set; mods never receive it.
// hidden: the game builds a cell for each question it asks; mods only read one.
#[doc(hidden)]
#[derive(Default)]
pub struct StructureCellParts<'a> {
    pub level: &'a str,
    pub generator: &'a str,
    pub structure_set: &'a str,
    pub seed: i64,
    pub cell: [i32; 2],
    pub spacing: i32,
    pub separation: i32,
    pub spread: StructureSpreadType,
    pub salt: i32,
}

impl<'a> StructureCell<'a> {
    // hidden: the game builds a cell for each question it asks; mods only read one.
    #[doc(hidden)]
    pub fn new(parts: StructureCellParts<'a>) -> Self {
        Self {
            side: crate::LoopSide::Server,
            level: parts.level,
            generator: parts.generator,
            structure_set: parts.structure_set,
            seed: parts.seed,
            cell: parts.cell,
            spacing: parts.spacing,
            separation: parts.separation,
            spread: parts.spread,
            salt: parts.salt,
        }
    }
}

/// Native code that picks the candidate of a random-spread structure set's cell.
///
/// The game can ask about the same cell from several threads and more than once.
/// Return the same answer for the same inputs, independent of thread, call order and
/// mutable game state. Choosing a chunk does not bypass frequency, exclusions,
/// distance limits, biome checks, or validation of a structure's actual start.
pub trait StructureCandidateSelector: Send + Sync + 'static {
    /// Choose the candidate for `cell`, before the game's placement and start checks.
    fn candidate(&self, cell: &StructureCell<'_>) -> StructureCandidate;
}

pub(crate) struct StructureCandidateInfo {
    pub id: Box<str>,
    pub selector: Arc<dyn StructureCandidateSelector>,
}

/// Startup declarations, for the executable to hand to the world generator.
// hidden: the executable's startup reads these; mod authoring code never calls it.
#[doc(hidden)]
pub fn structure_candidate_declarations() -> Vec<(String, Arc<dyn StructureCandidateSelector>)> {
    crate::parts::installed_structure_candidate_list()
        .iter()
        .map(|entry| (entry.id.to_string(), entry.selector.clone()))
        .collect()
}
