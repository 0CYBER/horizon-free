pub use world::structure_candidate::{
    StructureCandidate, StructureCandidateSelector, StructureCell, StructureCellParts,
    StructureSpreadType,
};
pub use world::structure_placement_type::{
    StructurePlacementBiomes, StructurePlacementSet, StructurePlacementType,
};
pub use world::structure_type::{
    BiomeId, ChunkPos, FoundStructure, GenerationContext, HeightmapType, NoiseBlock, NoiseColumn,
    PieceBeardifier, PieceContext, StructureError, StructurePiece, StructureRandom, StructureType,
    TerrainAdjustment,
};
pub use world::structure_type::{JigsawSettings, PoolElement, PoolElementType, TemplatePool};
mod __private {
    pub use crate::world::structure_candidate::structure_candidate_declarations;
    /// The structure placement types the mods registered, for the executable to hand to the
    /// engine before any world opens.
    pub use crate::world::structure_placement_type::{
        StructurePlacementTypeDeclaration, structure_placement_type_declarations,
    };
    /// The registered structure types, for the executable to hand to the engine's
    /// `StructureRegistry` before any world opens.
    pub use crate::world::structure_type::{
        biome_id, pool_element_type_declarations, structure_type_declarations,
    };
}
