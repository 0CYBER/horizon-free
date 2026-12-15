use crate::collisions::PowderSnowSubject;
use horizon_world::{
    collision_context::{CollisionContext, CollisionEntity, CollisionItem, EntityContextKind},
    entity_obstruction::EntityIdentity,
};

impl super::Mob {
    /// `CollisionContext.of(entity)` for ray picks, including a mob lent to a goal.
    pub fn clip_context(&self) -> (CollisionContext<'_>, PowderSnowSubject<'_>) {
        let subject = self.collision_subject();
        let context = CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(u64::from(self.id)),
                kind: EntityContextKind::Living,
                y: self.position.y,
                descending: false,
                main_hand: subject.main_hand,
            },
            false,
        );
        (context, subject)
    }

    pub(super) fn collision_subject(&self) -> PowderSnowSubject<'_> {
        PowderSnowSubject {
            fall_distance: self.fall_distance,
            walkable_type: self.kind.flags.powder_snow_walkable,
            leather_boots: self
                .extra
                .slot_stack(horizon_items::equipment::FEET)
                .is_some_and(|stack| {
                    stack.count > 0 && stack.item.as_ref() == "minecraft:leather_boots"
                }),
            main_hand: Some(
                self.extra
                    .main_hand_stack()
                    .map_or(CollisionItem::EMPTY, |stack| CollisionItem {
                        item: &stack.item,
                        count: stack.count.min(i32::MAX as u32) as i32,
                    }),
            ),
            lava_walker: self.kind.flags.lava_walker,
            ..Default::default()
        }
    }
}

#[test]
fn lent_mob_clips_use_its_feet_and_current_equipment() {
    use horizon_core::{
        geometry::{Vec3, VoxelShape},
        position::BlockPos,
    };

    let mut mob = super::Mob::new(
        42,
        super::sensor_scan_tests::kind(),
        Vec3::new(0.5, 65.0, 0.5),
        0.0,
    );
    mob.extra.set_main_hand(Some("minecraft:light".into()));
    mob.extra.set_slot_id(
        horizon_items::equipment::FEET,
        Some("minecraft:leather_boots".into()),
    );
    let (context, subject) = mob.clip_context();
    assert!(context.is_holding_item("minecraft:light"));
    assert!(context.is_above(&VoxelShape::block(), BlockPos::new(0, 64, 0), false));
    assert!(!context.is_above(&VoxelShape::block(), BlockPos::new(0, 65, 0), false));
    assert!(subject.leather_boots);
}
