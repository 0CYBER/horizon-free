use super::*;

impl Game<'_> {
    /// A pickup packet arrived for a tracked entity on the client
    /// (`ClientboundTakeItemEntityPacket`, `ClientPacketListener.handleTakeItemEntity`),
    /// heard before the client plays the pickup sound, starts the pickup particle, and
    /// shrinks or removes `collected`. Client-side.
    pub(in crate::game) fn native_client_take_item_entity(
        &mut self,
        collected: EntityRef,
        collector: Option<EntityRef>,
        amount: i32,
    ) {
        self.fire_client_take_item_entity(collected, collector, amount);
    }
}

#[cfg(test)]
mod client_take_item_entity_tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_core::geometry::Vec3;
    use horizon_protocol::{
        connection::Pipe,
        entity_data::Value,
        item::Stack,
        packets::play::{AddEntity, Clientbound as C, SetEntityData, TakeItemEntity},
    };
    use mod_api::{ClientHost, ClientTakeItemEntityEvent, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    type HeardEntry = (u32, Option<u32>, i32, bool);

    struct Heard(Arc<Mutex<Vec<HeardEntry>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Heard {
        fn client_take_item_entity(
            &self,
            host: &mut dyn ClientHost,
            event: &mut ClientTakeItemEntityEvent,
        ) {
            let still_tracked = host.entity(event.collected.id()) == Some(event.collected);
            self.0.lock().unwrap().push((
                event.collected.id(),
                event.collector.map(|e| e.id()),
                event.amount,
                still_tracked,
            ));
        }
    }

    fn add_entity(game: &mut crate::game::Game<'_>, id: i32, kind_name: &str, x: f64) {
        let kind = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id(kind_name)
            .unwrap();
        game.handle_packet(C::AddEntity(AddEntity {
            id,
            uuid: id as u128,
            kind,
            position: [x, 0.0, 0.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
    }

    /// `ClientPacketListener.handleTakeItemEntity`: a client mod hears pickups of tracked
    /// dropped items, experience orbs, arrows, and tridents while the collected entity still
    /// resolves through `host.entity`, sees `None` when the collector is untracked, and hears
    /// nothing for an untracked collected entity.
    #[test]
    #[ignore = "daily"]
    fn a_client_hears_pickups_of_entities_it_tracks() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods =
            vec![ModEntry::new("heard", Box::new(Heard(Arc::clone(&heard))))].into();
        with_mods(mods, || {
            with_client_game(|game| {
                let (client, _server) = Pipe::pair();
                game.connect_local(client, "TakeItemTest").unwrap();
                {
                    let remote = game.remote.as_mut().unwrap();
                    remote.logged_in = true;
                    remote.entity_id = 7;
                    remote.profile = 42;
                }
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(game.motion, Vec3::ZERO).unwrap(),
                );

                // Tracked dropped item (id 10) with an ItemStack in SetEntityData.
                add_entity(game, 10, "minecraft:item", 1.0);
                let stone_item = game
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:item")
                    .unwrap()
                    .id("minecraft:stone")
                    .unwrap();
                game.handle_packet(C::SetEntityData(SetEntityData {
                    id: 10,
                    values: vec![(8, 7, Value::Item(Some(Stack::new(stone_item, 3))))],
                }))
                .unwrap();
                assert!(game.dropped.iter().any(|d| d.id == 10));

                // Tracked experience orb (id 11), arrow (id 12), trident (id 13), and zombie (id 20).
                add_entity(game, 11, "minecraft:experience_orb", 2.0);
                add_entity(game, 12, "minecraft:arrow", 3.0);
                add_entity(game, 13, "minecraft:trident", 4.0);
                add_entity(game, 20, "minecraft:zombie", 5.0);

                // Negative protocol ids: a server may add an orb with id -1 and a
                // zombie with id -2; the hook still hears them, with the signed
                // ids' bit patterns as the handles' ids.
                add_entity(game, -1, "minecraft:experience_orb", 6.0);
                add_entity(game, -2, "minecraft:zombie", 7.0);

                // 1. Local player (7) takes dropped item (10), amount 3.
                game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                    item: 10,
                    player: 7,
                    amount: 3,
                }))
                .unwrap();
                assert!(
                    !game.dropped.iter().any(|d| d.id == 10),
                    "dropped item removed after pickup"
                );
                assert!(game.entity(10).is_none());

                // 2. Local player (7) takes experience orb (11), amount 1.
                game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                    item: 11,
                    player: 7,
                    amount: 1,
                }))
                .unwrap();
                assert!(
                    game.orbs.iter().any(|o| o.id == 11),
                    "orb stays tracked after pickup"
                );

                // 3. Tracked zombie (20) takes arrow (12), amount 1.
                game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                    item: 12,
                    player: 20,
                    amount: 1,
                }))
                .unwrap();
                assert!(
                    !game.creatures.projectiles.iter().any(|p| p.id == 12),
                    "arrow removed after pickup"
                );
                assert!(game.entity(12).is_none());

                // 4. Untracked collector (999) takes trident (13), amount 1.
                game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                    item: 13,
                    player: 999,
                    amount: 1,
                }))
                .unwrap();
                assert!(
                    !game.tridents.iter().any(|t| t.id == 13),
                    "trident removed after pickup"
                );
                assert!(game.entity(13).is_none());

                // 5. Tracked zombie (-2) takes experience orb (-1), amount 1.
                game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                    item: -1,
                    player: -2,
                    amount: 1,
                }))
                .unwrap();

                // 6. Untracked collected entity (888) does not fire the hook.
                game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                    item: 888,
                    player: 7,
                    amount: 1,
                }))
                .unwrap();
            });
        });

        assert_eq!(
            *heard.lock().unwrap(),
            vec![
                (10, Some(7), 3, true),
                (11, Some(7), 1, true),
                (12, Some(20), 1, true),
                (13, None, 1, true),
                (-1_i32 as u32, Some(-2_i32 as u32), 1, true),
            ]
        );
    }
}
