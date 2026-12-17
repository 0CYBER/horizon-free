//! Armor stand pose rotation and display-flag reads on either side
//! (`ArmorStand.getHeadPose` .. `getRightLegPose`, `DATA_CLIENT_FLAGS`).
use super::{Game, commands::Target};
use mod_api::{ArmorStandFlags, ArmorStandPose, EntityRef};

impl Game<'_> {
    /// An armor stand's six limb rotations (`ArmorStand.getHeadPose` through
    /// `getRightLegPose`), in degrees, on either side.
    pub(in crate::game) fn entity_armor_stand_pose(
        &self,
        entity: EntityRef,
    ) -> Option<ArmorStandPose> {
        let Target::Stand(id) = self.native_entity_read_target(entity)? else {
            return None;
        };
        let stand = self.armor_stands.iter().find(|s| s.id == id)?;
        Some(ArmorStandPose::new(
            stand.pose[0],
            stand.pose[1],
            stand.pose[2],
            stand.pose[3],
            stand.pose[4],
            stand.pose[5],
        ))
    }

    /// An armor stand's synced display flags (`ArmorStand.DATA_CLIENT_FLAGS`),
    /// on either side.
    pub(in crate::game) fn entity_armor_stand_flags(
        &self,
        entity: EntityRef,
    ) -> Option<ArmorStandFlags> {
        let Target::Stand(id) = self.native_entity_read_target(entity)? else {
            return None;
        };
        let stand = self.armor_stands.iter().find(|s| s.id == id)?;
        Some(ArmorStandFlags::new(
            stand.small,
            stand.show_arms,
            !stand.no_base_plate,
            stand.marker,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        native_client_session::tests::logged_client,
        native_entity_refs::tests::{with_client_game, with_game},
    };
    use horizon_client::entities::ArmorStand;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::entity_data::Value;
    use horizon_protocol::packets::play;
    use mod_api::{ArmorStandFlags, ArmorStandPose, EntityRef};

    #[test]
    fn armor_stand_pose_and_flags_read_the_stand() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }

        let pose = ArmorStandPose::new(
            [10.0, 20.0, 30.0],
            [1.0, 2.0, 3.0],
            [-15.0, 5.0, -25.0],
            [15.0, -5.0, 25.0],
            [-3.0, 4.0, -6.0],
            [3.0, -4.0, 6.0],
        );
        let flags = ArmorStandFlags::new(true, true, false, true);

        // Server side: reads the stand's pose and flags directly; None for other kinds and stale handles.
        with_game(|game| {
            let mut stand = ArmorStand::new(41, Vec3::ZERO, 0.0);
            stand.pose = [
                pose.head,
                pose.body,
                pose.left_arm,
                pose.right_arm,
                pose.left_leg,
                pose.right_leg,
            ];
            stand.small = flags.small;
            stand.show_arms = flags.show_arms;
            stand.no_base_plate = !flags.show_base_plate;
            stand.marker = flags.marker;
            game.armor_stands.push(stand);

            let default_stand = ArmorStand::new(42, Vec3::ZERO, 0.0);
            game.armor_stands.push(default_stand);

            let cow_kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(Mob::new(43, cow_kind, Vec3::ZERO, 0.0));

            let host = &*game as &dyn mod_api::ServerHost;
            let stand_ref = game.entity(41).unwrap();
            let default_ref = game.entity(42).unwrap();
            let cow_ref = game.entity(43).unwrap();
            let stale = EntityRef::new(mod_api::WorldEpoch::new(0), 41);

            assert_eq!(stand_ref.armor_stand_pose(host), Some(pose));
            assert_eq!(stand_ref.armor_stand_flags(host), Some(flags));
            assert_eq!(
                default_ref.armor_stand_flags(host),
                Some(ArmorStandFlags::new(false, false, true, false))
            );
            assert_eq!(cow_ref.armor_stand_pose(host), None);
            assert_eq!(cow_ref.armor_stand_flags(host), None);
            assert_eq!(stale.armor_stand_pose(host), None);
            assert_eq!(stale.armor_stand_flags(host), None);
        });

        // Client side: reads synced DATA_*_POSE and DATA_CLIENT_FLAGS from packets.
        with_client_game(|game| {
            let _server = logged_client(game);
            let kind = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:armor_stand")
                .unwrap();
            game.handle_packet(play::Clientbound::AddEntity(play::AddEntity {
                id: 20,
                uuid: 20,
                kind,
                position: [1.5, 64.0, 2.5],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }))
            .unwrap();
            game.spawn_entity(21, 21, "minecraft:cow", [2.5, 64.0, 2.5], [0.0; 3]);
            game.handle_packet(play::Clientbound::SetEntityData(play::SetEntityData {
                id: 20,
                values: vec![
                    (15, 0, Value::Byte(1 | 4 | 8 | 16)),
                    (16, 8, Value::Floats(pose.head.to_vec())),
                    (17, 8, Value::Floats(pose.body.to_vec())),
                    (18, 8, Value::Floats(pose.left_arm.to_vec())),
                    (19, 8, Value::Floats(pose.right_arm.to_vec())),
                    (20, 8, Value::Floats(pose.left_leg.to_vec())),
                    (21, 8, Value::Floats(pose.right_leg.to_vec())),
                ],
            }))
            .unwrap();

            let stand_ref = game.entity(20).unwrap();
            let cow_ref = game.entity(21).unwrap();
            let stale = EntityRef::new(mod_api::WorldEpoch::new(0), 20);
            let host = &*game as &dyn mod_api::ClientHost;

            assert_eq!(stand_ref.armor_stand_pose(host), Some(pose));
            assert_eq!(stand_ref.armor_stand_flags(host), Some(flags));
            assert_eq!(cow_ref.armor_stand_pose(host), None);
            assert_eq!(cow_ref.armor_stand_flags(host), None);
            assert_eq!(stale.armor_stand_pose(host), None);
            assert_eq!(stale.armor_stand_flags(host), None);

            // An update to DATA_CLIENT_FLAGS is visible immediately.
            game.handle_packet(play::Clientbound::SetEntityData(play::SetEntityData {
                id: 20,
                values: vec![(15, 0, Value::Byte(4))],
            }))
            .unwrap();
            assert_eq!(
                stand_ref.armor_stand_flags(&*game as &dyn mod_api::ClientHost),
                Some(ArmorStandFlags::new(false, true, true, false))
            );

            // Removal invalidates the handle.
            game.handle_packet(play::Clientbound::RemoveEntities(play::RemoveEntities {
                ids: vec![20],
            }))
            .unwrap();
            assert_eq!(
                stand_ref.armor_stand_pose(&*game as &dyn mod_api::ClientHost),
                None
            );
            assert_eq!(
                stand_ref.armor_stand_flags(&*game as &dyn mod_api::ClientHost),
                None
            );
        });
    }
}
