//! `client_entity_leave` over the packets that take an entity from the client.
#![cfg(test)]
use crate::game::{
    Game, native_client_session::tests::logged_client, native_entity_refs::tests::with_client_game,
};
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;
use horizon_mod_runtime::attachments::{AttachmentSync, Holder};
use horizon_protocol::attachment_sync::{Message, encode};
use horizon_protocol::entity_data::Value;
use horizon_protocol::packets::play::{
    AddEntity, Clientbound as C, RemoveEntities, Respawn, SetEntityData, SpawnInfo, TakeItemEntity,
};
use mod_api::ClientEntityLeaveReason::{self, LevelClosed, Removed, Replaced};
use mod_api::{
    AttachmentCodec, AttachmentType, ClientEntityLeaveEvent, ClientHost, Hooks, Host, ModEntry,
};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex};

/// The id, type, UUID, x and reason of a call, and whether the handle still read the position.
type Told = (u32, String, u128, f64, ClientEntityLeaveReason, bool);

static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "leave",
    name: "value",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: |n| Ok([("n".into(), Tag::Int(*n))].into()),
        decode: |c| match c.get(&"n".into()) {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(mod_api::AttachmentError::Decode),
        },
    }),
    copy_on_death: false,
    sync: true,
};

/// The server's `value` on the entity `id`.
fn sync(game: &mut Game<'_>, id: u32, value: i32) {
    let changes = vec![AttachmentSync {
        namespace: "leave".into(),
        name: "value".into(),
        value: Some([("n".into(), Tag::Int(value))].into()),
    }];
    let message = Message {
        holder: Holder::Entity(id),
        replace: true,
        changes,
    };
    game.remote_attachment_sync(&encode(&message).unwrap());
}

/// What a mod was told, the attachments of the entities that had one, and the glowing ones.
struct Heard(
    Arc<Mutex<Vec<Told>>>,
    Arc<Mutex<Vec<(u32, i32)>>>,
    Arc<Mutex<Vec<u32>>>,
);
#[mod_api::__subscriptions]
impl Hooks for Heard {
    fn client_entity_leave(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ClientEntityLeaveEvent<'_>,
    ) {
        let reads = host.entity(event.entity.id()) == Some(event.entity)
            && event.entity.position(host) == Some(event.position);
        if (host.client_entity_flags(event.entity)).is_some_and(|flags| flags.glowing) {
            self.2.lock().unwrap().push(event.entity.id());
        }
        let any: &mut dyn Host = host;
        if let Ok(value @ 1..) = VALUE.get(any.attachments(), Holder::Entity(event.entity.id())) {
            self.1.lock().unwrap().push((event.entity.id(), value));
        }
        self.0.lock().unwrap().push((
            event.entity.id(),
            event.kind.to_string(),
            event.uuid.0,
            event.position[0],
            event.reason,
            reads,
        ));
    }
}

fn add(game: &mut Game<'_>, id: i32, uuid: u128, kind: &str, x: f64) {
    let kinds = &game.remote.as_ref().unwrap().builtin;
    let kind = kinds
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    game.handle_packet(C::AddEntity(AddEntity {
        id,
        uuid,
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

/// The server's glowing flag on the entity `id`.
fn glow(game: &mut Game<'_>, id: i32) {
    let values = vec![(0, 0, Value::Byte(1 << 6))];
    game.handle_packet(C::SetEntityData(SetEntityData { id, values }))
        .unwrap();
}

/// Each entity is told once while it still answers, then answers nothing: a removal packet (with
/// an id twice, one the client never had and its own player), an id given to another entity, an
/// item taken whole, and the level closing with the rest, by id, their attachments still there.
#[test]
#[ignore = "daily"]
fn every_way_out_of_the_client_is_told_once() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::new(Mutex::new(Vec::new()));
    let glowed = Arc::new(Mutex::new(Vec::new()));
    let hears = Heard(heard.clone(), kept.clone(), glowed.clone());
    let mods: mod_api::Mods = vec![ModEntry::new("heard", Box::new(hears))].into();
    with_mods(mods, || {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let me = game.remote.as_ref().unwrap().entity_id;
            let told = |id: u32, kind: &str, uuid, x, reason| {
                (id, format!("minecraft:{kind}"), uuid, x, reason, true)
            };
            let take = || std::mem::take(&mut *heard.lock().unwrap());

            add(game, 20, 120, "minecraft:zombie", 5.0);
            add(game, 21, 121, "minecraft:arrow", 6.0);
            add(game, -2, 122, "minecraft:item_display", 7.0);
            glow(game, 20);
            assert_eq!(take(), []);
            let zombie = game.entity(20).unwrap();
            game.handle_packet(C::RemoveEntities(RemoveEntities {
                ids: vec![20, 999, 20, me, 21, -2],
            }))
            .unwrap();
            let expected = [
                told(20, "zombie", 120, 5.0, Removed),
                told(21, "arrow", 121, 6.0, Removed),
                told(-2_i32 as u32, "item_display", 122, 7.0, Removed),
            ];
            assert_eq!(take(), expected);
            assert_eq!(game.entity_position(zombie), None);

            add(game, 30, 130, "minecraft:pig", 1.0);
            glow(game, 30);
            add(game, 30, 131, "minecraft:cow", 2.0);
            assert_eq!(take(), [told(30, "pig", 130, 1.0, Replaced)]);

            // One whose new entity has another's UUID goes too, and nothing takes its place, not
            // for a recording either.
            add(game, 33, 135, "minecraft:pig", 1.5);
            glow(game, 33);
            add(game, 33, 131, "minecraft:cow", 2.0);
            assert_eq!(take(), [told(33, "pig", 135, 1.5, Replaced)]);
            assert_eq!(std::mem::take(&mut *glowed.lock().unwrap()), [20, 30, 33]);
            assert_eq!(game.remote.as_ref().unwrap().entity_mirror.len(), 1);

            add(game, 31, 132, "minecraft:item", 3.0);
            let taken = TakeItemEntity {
                item: 31,
                player: me,
                amount: 1,
            };
            game.handle_packet(C::TakeItemEntity(taken)).unwrap();
            assert_eq!(take(), [told(31, "item", 132, 3.0, Removed)]);

            // An orb and what is left of an item stay.
            add(game, 32, 134, "minecraft:experience_orb", 3.0);
            game.handle_packet(C::TakeItemEntity(TakeItemEntity {
                item: 32,
                player: me,
                amount: 1,
            }))
            .unwrap();
            assert_eq!(take(), []);

            // A respawn in the same level keeps its entities; one into another level doesn't.
            let respawn = |dimension: &str| {
                C::Respawn(Respawn {
                    spawn: SpawnInfo {
                        dimension_type: 0,
                        dimension: dimension.into(),
                        game_type: 0,
                        previous_game_type: None,
                        flat: false,
                        last_death: None,
                        portal_cooldown: 0,
                        sea_level: 63,
                    },
                    keep: 0,
                })
            };
            add(game, 29, 133, "minecraft:oak_boat", 4.0);
            let remote = game.remote.as_mut().unwrap();
            let here = remote.level.clone();
            // As a login leaves it.
            remote.heard_level = Some(here.clone());
            game.handle_packet(respawn(&here)).unwrap();
            assert_eq!(take(), []);
            sync(game, 30, 5);
            game.handle_packet(respawn("minecraft:the_nether")).unwrap();
            let expected = [
                told(29, "oak_boat", 133, 4.0, LevelClosed),
                told(30, "cow", 131, 2.0, LevelClosed),
                told(32, "experience_orb", 134, 3.0, LevelClosed),
            ];
            assert_eq!(take(), expected);
            assert_eq!(std::mem::take(&mut *kept.lock().unwrap()), [(30, 5)]);

            // So does leaving the server, once.
            add(game, 40, 140, "minecraft:pig", 8.0);
            sync(game, 40, 6);
            game.leave_server(None).unwrap();
            assert_eq!(take(), [told(40, "pig", 140, 8.0, LevelClosed)]);
            assert_eq!(*kept.lock().unwrap(), [(40, 6)]);
        });
    });
}
