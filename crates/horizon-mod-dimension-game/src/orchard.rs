//! A data pack chooses fruit for the entrance. The structure always adds
//! the most common fruit on the far side and a marker after both pieces.
//! A nearby lookout exercises ordinary template connectors.
use mod_api::{
    BlockMetadata, BoundingBox, Compound, FoundStructure, GenerationContext, JigsawSettings,
    PieceContext, PoolElement, PoolElementType, StructureError, StructurePiece, StructureRotation,
    StructureType, Tag,
};
use std::sync::Arc;

pub(super) enum Site {
    Orchard,
    Lookout,
}
pub(super) struct Fruit;

impl PoolElementType for Fruit {
    fn decode(&self, data: &Compound) -> Result<PoolElement, StructureError> {
        let Some(Tag::String(fruit)) = data.get(&"fruit".into()) else {
            return Err(StructureError("missing fruit".into()));
        };
        Ok(PoolElement::feature(&fruit.to_string_lossy(), false))
    }
}

impl StructureType for Site {
    fn find_generation_point(&self, context: &mut dyn GenerationContext) -> Option<FoundStructure> {
        let chunk = context.chunk();
        let [x, z] = [chunk.x * 16, chunk.z * 16];
        let settings = match self {
            Self::Orchard => JigsawSettings::new("test:orchard", [x, 81, z], 1),
            Self::Lookout => {
                let mut settings =
                    JigsawSettings::new("minecraft:pillager_outpost/base_plates", [x, 145, z], 1);
                settings.max_distance = [80, 256];
                settings
            }
        };
        let position = context.assemble_jigsaw(&settings)?;
        if matches!(self, Self::Orchard) {
            let (fruit, _) = context
                .template_pool("test:orchard")?
                .elements
                .into_iter()
                .max_by_key(|e| e.1)?;
            context.add_pool_piece(fruit, [x - 8, 80, z], StructureRotation::None, true)?;
        }
        Some(FoundStructure {
            position,
            pieces: vec![],
        })
    }

    fn after_place(
        &self,
        context: &mut dyn PieceContext,
        pieces: &[BoundingBox],
    ) -> Result<(), StructureError> {
        if matches!(self, Self::Orchard) {
            let [x, y, z] = pieces[0].min;
            context.place_feature("test:marker", [x + 10, y, z])?;
        }
        Ok(())
    }

    fn load_piece(
        &self,
        _: &dyn BlockMetadata,
        _: &Compound,
    ) -> Result<Arc<dyn StructurePiece>, StructureError> {
        Err(StructureError(
            "all site pieces use the jigsaw loader".into(),
        ))
    }
}
