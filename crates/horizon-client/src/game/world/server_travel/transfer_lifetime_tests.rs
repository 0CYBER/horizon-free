use super::*;
use horizon_client::join_seq::Joined;
use horizon_mod_runtime::attachments::{
    AttachmentLifetime, AttachmentType, Attachments, HasAttachmentLifetime, Holder,
    index::AttachmentIndex,
};
use std::sync::{Arc, Mutex};

static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "transfer",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync: false,
};

fn removal<T: Rideable + horizon_client::join_seq::Joined + HasAttachmentLifetime>(mut owner: T) {
    let index = Arc::new(Mutex::new(AttachmentIndex::default()));
    let mut map = Attachments::default();
    VALUE.set(&mut map, Holder::Entity(owner.id()), 17).unwrap();
    owner.attachment_lifetime().bind(&mut map, &index, 42u32);
    let mut list: horizon_client::join_seq::JoinList<T> = [owner].into_iter().collect();
    let id = list[0].id();
    let key = ("test".into(), "transfer".into());
    let retained = index.lock().unwrap().snapshot(&key);
    let moved = take_vehicle(&mut list, id, Vec3::ZERO, 0.0, Vec3::ZERO).unwrap();
    assert!(list.is_empty());
    assert!(index.lock().unwrap().snapshot(&key).is_empty());
    VALUE.set(&mut map, Holder::Entity(id), 18).unwrap();
    assert!(index.lock().unwrap().snapshot(&key).is_empty());
    assert_eq!(retained[0].entry.read(&VALUE), Ok(&17));
    drop(moved);
}

#[test]
fn transfer_removal_retires_before_returning_the_vehicle() {
    removal(minecarts::Minecart::new(
        71,
        minecarts::CartKind::Rideable,
        Vec3::ZERO,
    ));
    removal(boats::Boat::new(72, Arc::from("oak"), Vec3::ZERO, 0.0));
}

#[test]
#[ignore = "daily"]
fn transfer_arrival_rebinds_only_bound_owners_with_the_same_id() {
    for kind in ["minecraft:minecart", "minecraft:oak_boat", "minecraft:pig"] {
        for bound in [true, false] {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.tickets.update(None);
                let target = game
                    .summon_with_nbt(kind, [0.5, 70.0, 0.5], "{}")
                    .unwrap()
                    .unwrap();
                let id = match target {
                    super::super::commands::Target::Cart(id)
                    | super::super::commands::Target::Boat(id)
                    | super::super::commands::Target::Mob(id) => id,
                    _ => panic!("unexpected vehicle target"),
                };
                let old_join = match kind {
                    "minecraft:minecart" => game.carts[0].join_seq(),
                    "minecraft:oak_boat" => game.boats[0].join_seq(),
                    _ => game.mobs[0].join_seq(),
                };
                assert!(old_join.is_joined());
                let uuid = game.uuid_for(id);
                let source = game.dim;
                let source_ref = game.entity(id).unwrap();
                let source_index = game.attachment_indexes.entry(source).or_default().clone();
                let mut map = Attachments::default();
                VALUE.set(&mut map, Holder::Entity(id), 17).unwrap();
                let old =
                    if bound {
                        Some(map.bind_index(
                            &source_index,
                            mod_api::AttachmentHolder::Entity(source_ref),
                        ))
                    } else {
                        None
                    };
                macro_rules! slot {
                    ($list:ident) => {
                        game.$list.update(0, |entity| {
                            if let Some(old) = &old {
                                *entity.attachment_lifetime() =
                                    AttachmentLifetime::new(old.clone());
                            }
                        })
                    };
                }
                match kind {
                    "minecraft:minecart" => slot!(carts),
                    "minecraft:oak_boat" => slot!(boats),
                    _ => slot!(mobs),
                }
                let key = ("test".into(), "transfer".into());
                let retained = source_index.lock().unwrap().snapshot(&key);
                let mut stale_map = map.clone();
                game.entity_attachments.insert(id, map);
                game.enter_level(Dim::Nether).unwrap();
                let destination_ref =
                    mod_api::EntityRef::new(game.level(game.dim.id()).unwrap().epoch(), id);
                assert_eq!(source_ref, destination_ref);
                game.arrive_vehicle(source, id, Vec3::ZERO, 0.0);
                macro_rules! transferred {
                    ($list:ident) => {{
                        let parked = game.levels.parked_mut(source).unwrap();
                        assert!(
                            !parked
                                .$list
                                .iter()
                                .any(|e| e.id == id || e.join_seq() == old_join)
                        );
                        let arrived = game.$list.iter().find(|e| e.id == id).unwrap();
                        assert!(arrived.join_seq().is_joined());
                        assert_ne!(arrived.join_seq(), old_join);
                        assert!(!game.$list.iter().any(|e| e.join_seq() == old_join));
                    }};
                }
                match kind {
                    "minecraft:minecart" => transferred!(carts),
                    "minecraft:oak_boat" => transferred!(boats),
                    _ => transferred!(mobs),
                }
                assert!(source_index.lock().unwrap().snapshot(&key).is_empty());
                let destination_index =
                    game.attachment_indexes.entry(game.dim).or_default().clone();
                let rows = destination_index.lock().unwrap().snapshot(&key);
                assert_eq!(rows.len(), usize::from(bound));
                if let Some(old) = old {
                    let current = match kind {
                        "minecraft:minecart" => game
                            .carts
                            .update(0, |e| e.attachment_lifetime().registration().unwrap()),
                        "minecraft:oak_boat" => game
                            .boats
                            .update(0, |e| e.attachment_lifetime().registration().unwrap()),
                        _ => game.mobs[0].attachment_lifetime.registration().unwrap(),
                    };
                    assert!(!old.same_registration(&current));
                    assert_eq!(
                        rows[0].holder,
                        mod_api::AttachmentHolder::Entity(destination_ref)
                    );
                    assert_eq!(rows[0].entry.read(&VALUE), Ok(&17));
                    assert!(!old.unregister());
                    drop(AttachmentLifetime::new(old));
                    VALUE.set(&mut stale_map, Holder::Entity(id), 99).unwrap();
                    assert_eq!(
                        destination_index.lock().unwrap().snapshot(&key)[0]
                            .entry
                            .read(&VALUE),
                        Ok(&17)
                    );
                    assert_eq!(retained[0].entry.read(&VALUE), Ok(&17));
                    for index in [&source_index, &destination_index] {
                        assert_eq!(
                            index.lock().unwrap().validate_row(&retained[0]),
                            Err(horizon_mod_runtime::attachments::AttachmentRowError::StaleHolder)
                        );
                    }
                    assert_eq!(
                        destination_index.lock().unwrap().validate_row(&rows[0]),
                        Ok(())
                    );
                }
                assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
            });
        }
    }
}
