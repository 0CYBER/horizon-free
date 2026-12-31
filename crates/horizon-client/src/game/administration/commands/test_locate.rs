//! `TestCommand`'s `locate`, `pos` and `create`.
use super::{Context, Game, R};
use crate::game::test_instances::TestDef;
use horizon_client::{
    containers::BlockEntity,
    test_instance_block::{Status, TestInstanceBlock},
};
use horizon_world::worldgen::structure::Rotation;

type Pos = (i32, i32, i32);

impl Game<'_> {
    /// `TestCommand.locate`.
    pub(super) fn test_locate(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::test_locate::test_locate(self, ctx)
    }

    /// `TestCommand.showPos`, but for the highlight the client draws
    /// (`ClientboundGameTestHighlightPosPacket`).
    pub(super) fn test_show_pos(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::test_locate::test_show_pos(self, ctx)
    }

    /// `TestCommand.createNewStructure`.
    pub(super) fn test_create(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::test_locate::test_create(self, ctx)
    }

    /// `StructureUtils.createNewEmptyTest`.
    pub(super) fn create_empty_test(&mut self, key: &str, at: Pos, size: [i32; 3]) {
        let padding = self.test_def(key).map_or(0, |d: TestDef| d.padding);
        let corner =
            TestInstanceBlock::structure_pos_of([at.0 + padding, at.1 + padding, at.2 + padding]);
        // getStructureBoundingBox(getStructurePos(testPos), size, NONE)
        let area = horizon_core::bounding_box::BoundingBox::new(
            corner,
            [0, 1, 2].map(|i| corner[i] + size[i] - 1),
        );
        self.clear_test_space(&area);
        self.set_test_block_state(
            at,
            "minecraft:test_instance_block",
            horizon_world::level::flags::UPDATE_ALL,
        );
        if self.test_instance_at(at).is_none() {
            self.world.block_entities.insert(
                at,
                BlockEntity::TestInstanceBlock(Box::<TestInstanceBlock>::default()),
            );
        }
        if let Some(block) = self.test_instance_mut(at) {
            block.data.test = Some(key.to_owned());
            block.data.size = size;
            block.data.rotation = Rotation::None;
            block.data.ignore_entities = false;
            block.data.status = Status::Cleared;
            block.data.error_message = None;
        }
        self.mark_block_entity_updated(at);
    }
}
