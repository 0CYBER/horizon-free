//! A mod of the SDK of c666da0ce8 (revision 3) is told of `living_heal`, the living motion hooks
//! and `entity_leave_level` as that SDK had their events, and its changes to them arrive.
use super::*;

const SDK: u32 = 3;

/// No older mod is lent it.
struct Living;
impl mod_api::LivingEntityView for Living {
    fn id(&self) -> u32 {
        7
    }
    fn kind(&self) -> Option<mod_api::EntityTypeKey> {
        None
    }
    fn health(&self) -> Option<f32> {
        None
    }
    fn absorption(&self) -> Option<f32> {
        None
    }
    fn max_health(&self) -> Option<f32> {
        None
    }
    fn effect(&self, _: mod_api::EffectKey) -> Option<mod_api::ActiveEffect> {
        None
    }
    fn effects(&self) -> Option<Vec<mod_api::ActiveEffect>> {
        None
    }
    fn potion_affected(&self, _: mod_api::EffectKey) -> bool {
        false
    }
    fn attribute_value(&self, _: &str) -> Option<f64> {
        None
    }
    fn attribute_base_value(&self, _: &str) -> Option<f64> {
        None
    }
    fn no_ai(&self) -> Option<bool> {
        None
    }
}

/// Calls the wasm mod, which answers what it is sent with `guest`.
fn told(guest: fn(&[u8]) -> Vec<u8>, call: impl FnOnce(&WasmMod)) {
    OLDER_GUEST.set(Some((SDK, guest)));
    call(&WasmMod::default());
    OLDER_GUEST.set(None);
}

/// A text as it crosses: its length, then its bytes.
fn text(text: &str) -> Vec<u8> {
    [&(text.len() as u32).to_le_bytes(), text.as_bytes()].concat()
}

/// A motion event with the value `value`, as that SDK's hooks read it.
fn motion(value: f32) -> Vec<u8> {
    [
        &7u32.to_le_bytes()[..],
        &text("minecraft:zombie"),
        &value.to_le_bytes(),
    ]
    .concat()
}

/// Its answer to `motion(1.5)`: the entity, then the value it left in the event.
fn doubled(sent: &[u8]) -> Vec<u8> {
    assert_eq!(sent, motion(1.5));
    [7u32.to_le_bytes(), (1.5f32 * 2.0).to_le_bytes()].concat()
}

#[test]
fn an_older_mod_changes_a_living_entitys_motion() {
    let (entity, kind, living) = (7, "minecraft:zombie", &Living);
    let mut jump = mod_api::LivingJumpPowerEvent {
        entity,
        kind,
        living,
        power: 1.5,
    };
    told(doubled, |older| {
        older.living_jump_power(&Context, &mut jump)
    });
    let mut speed = mod_api::LivingSpeedEvent {
        entity,
        kind,
        living,
        speed: 1.5,
    };
    told(doubled, |older| older.living_speed(&Context, &mut speed));
    let mut flying = mod_api::LivingFlyingSpeedEvent {
        entity,
        kind,
        living,
        speed: 1.5,
    };
    told(doubled, |older| {
        older.living_flying_speed(&Context, &mut flying);
    });
    assert_eq!((jump.power, speed.speed, flying.speed), (3.0, 3.0, 3.0));
}

#[test]
fn an_older_mod_changes_and_cancels_a_heal() {
    let mut event = mod_api::LivingHealEvent {
        entity: 7,
        living: &Living,
        amount: 1.5,
        cancelled: false,
    };
    told(
        |sent| {
            assert_eq!(
                sent,
                [&[7, 0, 0, 0][..], &1.5f32.to_le_bytes(), &[0]].concat()
            );
            let mut answer = Writer::for_revision(SDK);
            answer.put(&mod_api::Flow::Cancel);
            answer.put(&7u32);
            answer.put(&4f32);
            answer.put(&true);
            answer.into_bytes()
        },
        |older| {
            let flow = older.living_heal(&Context, &mut event);
            assert!(matches!(flow, mod_api::Flow::Cancel));
        },
    );
    assert_eq!((event.amount, event.cancelled), (4.0, true));
}

#[test]
fn an_older_mod_hears_that_an_entity_left_without_the_reason_and_stack() {
    let reason = mod_api::LeaveReason::UnloadedToChunk;
    let mut event = mod_api::EntityLeaveLevelEvent {
        dimension: "minecraft:overworld",
        entity: 7,
        kind: "minecraft:item",
        reason,
        stack: None,
    };
    told(
        |sent| {
            let known = [
                text("minecraft:overworld"),
                7u32.to_le_bytes().to_vec(),
                text("minecraft:item"),
            ];
            assert_eq!(sent, known.concat());
            // It may write the entity back, as every hook.
            9u32.to_le_bytes().to_vec()
        },
        |older| older.entity_leave_level(&mut guest::Guest, &mut event),
    );
    // Its answer was read, and what it knows nothing of stays.
    assert_eq!(event.entity, 9);
    assert!(event.reason == reason);
}

/// The SDK of 7ec3f5b46c, whose blast had no `tnt_owner`.
const FIRST_SDK: u32 = 2;

/// [`told`], by a part of a mod of [`FIRST_SDK`]. `guest` gets what follows the part's index.
fn told_part(guest: fn(&[u8]) -> Vec<u8>, call: impl FnOnce(&WasmHandler)) {
    let index = guest::add_handler(vec![guest::view::<dyn mod_api::BlockPart>(Arc::new(
        Silent,
    ))]);
    let part = WasmHandler {
        index,
        module: WasmMod::default(),
    };
    OLDER_GUEST.set(Some((FIRST_SDK, guest)));
    call(&part);
    OLDER_GUEST.set(None);
}
struct Silent;
#[mod_api::horizon_part]
impl mod_api::BlockPart for Silent {}

/// What `values` puts as [`FIRST_SDK`] wrote it.
fn first(values: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut out = Writer::for_revision(FIRST_SDK);
    values(&mut out);
    out.into_bytes()
}

#[test]
fn an_older_mod_spares_a_block_of_a_blast() {
    let mut blocks = vec![[1, 2, 3], [4, 5, 6]];
    let mut entities = Vec::new();
    let mut event = mod_api::ExplosionDetonateEvent {
        dimension: "minecraft:overworld",
        center: [0.5; 3],
        tnt_owner: Some(9),
        entities: &mut entities,
        blocks: &mut blocks,
    };
    OLDER_GUEST.set(Some((FIRST_SDK, |sent| {
        let known = first(|out| {
            out.put("minecraft:overworld");
            out.put(&[0.5f64; 3]);
            out.put(&Vec::<mod_api::EntityRef>::new());
            out.put(&vec![[1i32, 2, 3], [4, 5, 6]]);
        });
        assert_eq!(sent, known);
        first(|out| {
            out.put(&[0.5f64; 3]);
            out.put(&Vec::<mod_api::EntityRef>::new());
            out.put(&vec![[4i32, 5, 6]]);
        })
    })));
    WasmMod::default().explosion_detonate(&mut guest::Guest, &mut event);
    OLDER_GUEST.set(None);
    assert_eq!(event.tnt_owner, Some(9));
    assert_eq!(blocks, [[4, 5, 6]]);
}

#[test]
fn an_older_block_entity_part_answers_its_update_tag_without_the_level() {
    let entity = mod_api::ModBlockEntity::default();
    let mut event = mod_api::BlockEntityUpdateTagEvent {
        pos: [1, 64, 2],
        level: mod_api::LevelRef::new(
            mod_api::WorldEpoch::new(1),
            mod_api::DimensionKey::OVERWORLD,
        ),
        entity: &entity,
    };
    told_part(
        |sent| {
            let known = first(|out| {
                out.put(&[1i32, 64, 2]);
                out.put(&mod_api::ModBlockEntity::default());
            });
            // It ends with the position, then the entity, whose revision is its own.
            let tail = &sent[sent.len() - known.len()..];
            assert_eq!(tail[..12], known[..12]);
            first(|out| {
                out.put(&Some(mod_api::Compound::from([(
                    "count".into(),
                    mod_api::Tag::Int(7),
                )])));
                out.put(&[1i32, 64, 2]);
            })
        },
        |part| {
            use mod_api::BlockEntityPart as _;
            let tag = part.block_entity_update_tag(&mut event).unwrap();
            assert_eq!(tag.get(&"count".into()), Some(&mod_api::Tag::Int(7)));
        },
    );
}

#[test]
fn an_older_block_part_is_told_the_view_of_whoever_places_it() {
    use mod_api::{Direction, PlacementContext};
    let pos = mod_api::BlockPos::new(1, 64, 2);
    let mut placed = PlacementContext::new(pos, Direction::Up, None);
    placed.set_source(mod_api::PlacementSource::Player {
        yaw: 90.0,
        pitch: 10.0,
        sneaking: true,
    });
    // Hit block, face, point and `inside`, then the view as three values.
    let view = |context: PlacementContext, view: (f32, f32, bool)| {
        let sent = first(|out| {
            out.put(&mod_api::wire::published::PlacementContext::from(&context));
        });
        let tail = first(|out| {
            out.put(&view.0);
            out.put(&view.1);
            out.put(&view.2);
            out.put(&None::<mod_api::ItemKey>);
            out.put(&false);
        });
        assert!(sent.ends_with(&tail));
    };
    view(placed, (90.0, 10.0, true));
    let dispensed = PlacementContext::directional(pos, Direction::West, Direction::Up, None);
    view(dispensed, (90.0, 0.0, false));
}

#[test]
fn an_older_part_sees_the_attached_entity_and_keeps_its_level_and_position() {
    use mod_api::BlockEntityPart as _;
    let _phase = enter_world();
    install_counter();
    let level = mod_api::LevelRef::new(
        mod_api::WorldEpoch::new(1),
        mod_api::DimensionKey::OVERWORLD,
    );
    let pos = [4, 64, -8];
    let mut event = mod_api::BlockEntityOnLoadEvent {
        id: REGISTERED_KIND.get().unwrap(),
        entity: mod_api::__private::game::block_entity_ref(level, pos, 1),
        pos,
        level,
    };
    told_part(
        |sent| {
            let mut input = Reader::for_revision(sent, FIRST_SDK);
            let _handler: Id = input.take().unwrap();
            let _side: u32 = input.take().unwrap();
            let kind: mod_api::BlockEntityTypeKey = input.take().unwrap();
            assert_eq!(Some(kind), REGISTERED_KIND.get());
            let _: mod_api::BlockEntityRef = input.take().unwrap();
            assert!(input.rest().is_empty());
            let level = mod_api::LevelRef::new(
                mod_api::WorldEpoch::new(1),
                mod_api::DimensionKey::OVERWORLD,
            );
            first(|out| {
                out.put(&kind);
                out.put(&mod_api::__private::game::block_entity_ref(
                    level,
                    [4, 64, -8],
                    2,
                ));
            })
        },
        |part| part.block_entity_on_load(mod_api::HostSide::Server(&mut guest::Guest), &mut event),
    );
    assert_eq!(
        event.entity,
        mod_api::__private::game::block_entity_ref(level, pos, 2)
    );
    assert_eq!((event.pos, event.level), (pos, level));
}

#[test]
fn an_older_container_accepts_an_item_without_a_block_state() {
    use mod_api::BlockEntityPart as _;
    let _phase = enter_world();
    install_counter();
    let state: mod_api::BlockState =
        mod_api::BlockStateRecord::new(REGISTERED_BLOCK.get().unwrap(), 0).into();
    let mut event = mod_api::CanPlaceItemEvent {
        pos: mod_api::BlockPos::new(3, -5, 8),
        state,
        entity: &mod_api::ModBlockEntity::default(),
        slot: 2,
        stack: &mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 4).unwrap(),
    };
    told_part(
        |sent| {
            let mut input = Reader::for_revision(sent, FIRST_SDK);
            let _: Id = input.take().unwrap();
            let pos: [i32; 3] = input.take().unwrap();
            assert_eq!(pos, [3, -5, 8]);
            let _: mod_api::ModBlockEntity = input.take().unwrap();
            let slot: u32 = input.take().unwrap();
            let stack: mod_api::ItemStack = input.take().unwrap();
            assert!(input.rest().is_empty());
            assert_eq!((slot, stack.count()), (2, 4));
            first(|out| {
                out.put(&Some(true));
                out.put(&pos);
                out.put(&slot);
            })
        },
        |part| assert_eq!(part.can_place_item(&mut event), Some(true)),
    );
    assert_eq!(event.state, state);
}

#[test]
fn an_older_item_animation_stays_on_the_client() {
    use mod_api::{ItemPart as _, UseAnimation};
    let _phase = enter_world();
    install_counter();
    let stack = mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 3).unwrap();
    let mut animation = UseAnimation::Eat;
    told_part(
        |_| first(|out| out.put(&vec!["use_animation".to_owned()])),
        |part| {
            assert!(matches!(
                part.item_subscribed(),
                [Some(mod_api::HookId::UseAnimation)]
            ))
        },
    );
    told_part(
        |sent| {
            let mut input = Reader::for_revision(sent, FIRST_SDK);
            let _: Id = input.take().unwrap();
            let stack: mod_api::ItemStack = input.take().unwrap();
            assert_eq!(stack.count(), 3);
            assert_eq!(input.take::<UseAnimation>().unwrap(), UseAnimation::Eat);
            assert!(input.rest().is_empty());
            first(|out| out.put(&UseAnimation::Bow))
        },
        |part| {
            part.use_animation(
                &guest::Guest,
                &mut mod_api::UseAnimationEvent {
                    stack: &stack,
                    animation: &mut animation,
                },
            )
        },
    );
    assert_eq!(animation, UseAnimation::Bow);
    told_part(
        |_| panic!("a server call reached a client-only guest"),
        |part| {
            part.use_animation_v2(
                &guest::Guest,
                &mut mod_api::UseAnimationV2Event {
                    stack: &stack,
                    animation: &mut animation,
                },
            )
        },
    );
}

#[test]
fn an_older_guest_chooses_an_arm_pose_without_a_swing_flag() {
    use mod_api::{ArmPose, Hand, UseAnimation};
    let _phase = enter_world();
    install_counter();
    let stack = mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 1).unwrap();
    let humanoid = mod_api::HumanoidRenderState {
        main_hand: Some(&stack),
        off_hand: None,
        main_arm_left: false,
        use_hand: Some(Hand::Main),
        ticks_using_item: 3,
        use_animation: UseAnimation::Eat,
        main_arm_pose: ArmPose::Item,
        off_arm_pose: ArmPose::Empty,
        is_swinging: true,
    };
    let mut event = mod_api::GetArmPoseEvent {
        entity_id: 8,
        hand: Hand::Main,
        stack: &stack,
        humanoid: &humanoid,
    };
    OLDER_GUEST.set(Some((FIRST_SDK, |sent| {
        let stack = mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 1).unwrap();
        let before = first(|out| {
            out.put(&8u32);
            out.put(&Hand::Main);
            out.put(&stack);
            out.put(&Some(stack));
            out.put(&None::<mod_api::ItemStack>);
            out.put(&false);
            out.put(&Some(Hand::Main));
            out.put(&3i32);
            out.put(&UseAnimation::Eat);
            out.put(&ArmPose::Item);
            out.put(&ArmPose::Empty);
        });
        assert_eq!(sent, before);
        first(|out| {
            out.put(&Some(ArmPose::Bow));
            out.put(&8u32);
            out.put(&Hand::Main);
        })
    })));
    let result = WasmMod::default().get_arm_pose(&guest::Guest, &mut event);
    OLDER_GUEST.set(None);
    assert_eq!(result, Some(ArmPose::Bow));
}

#[test]
fn earlier_breathing_hooks_receive_the_loop_context_and_their_own_air_snapshot() {
    use mod_api::__private::game::BackendRefOf;
    struct Server;
    impl mod_api::Host for Server {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            Some(mod_api::BackendRef::of(self))
        }
    }
    mod_api::impl_host_areas!(Server);
    impl mod_api::ServerHost for Server {}
    mod_api::impl_server_host_areas!(Server);
    impl mod_api::Backend for Server {}
    mod_api::impl_backend_areas!(Server, except(keys, entities));
    impl mod_api::prelude::KeysBackend for Server {
        fn entity_type_key_id(&self, _: mod_api::EntityTypeKey) -> String {
            "minecraft:dolphin".to_owned()
        }
    }
    impl mod_api::prelude::EntitiesBackend for Server {
        fn entity_kind(&self, _: mod_api::EntityRef) -> Option<mod_api::EntityTypeKey> {
            mod_api::__private::resolved_entity_type_key("minecraft:dolphin")
        }
        fn entity_air_supply(&self, _: mod_api::EntityRef) -> Option<i32> {
            Some(17)
        }
        fn entity_max_air_supply(&self, _: mod_api::EntityRef) -> Option<i32> {
            Some(4800)
        }
    }

    fn breathe<const REV: u32>(sent: &[u8]) -> Vec<u8> {
        assert!(matches!(
            LoopContext::side(&guest::Guest),
            mod_api::LoopSide::Server
        ));
        let mut input = Reader::for_revision(sent, REV);
        assert_eq!(input.take::<u32>().unwrap(), 9);
        assert_eq!(input.take::<String>().unwrap(), "minecraft:dolphin");
        let mut answer = Writer::for_revision(REV);
        answer.put(&9u32);
        if REV == 2 {
            assert_eq!(input.take::<[i32; 2]>().unwrap(), [17, 4800]);
            answer.put(&[17i32, 4800]);
        }
        assert_eq!(input.take::<(bool, i32, i32)>().unwrap(), (false, 1, 0));
        assert!(input.rest().is_empty());
        answer.put(&(true, 0i32, 42i32));
        answer.into_bytes()
    }
    mod_api::testing::with_mods(vec![].into(), || {
        mod_api::__private::resolve_entity_types(["minecraft:dolphin"]).unwrap();
        let _phase = enter_world();
        let entity =
            mod_api::LivingRef::new(mod_api::EntityRef::new(mod_api::WorldEpoch::new(1), 9));
        for revision in [1, 2] {
            let mut event = mod_api::LivingBreatheEvent {
                entity,
                can_breathe: false,
                consume: 1,
                refill: 0,
            };
            OLDER_GUEST.set(Some((
                revision,
                if revision == 1 {
                    breathe::<1>
                } else {
                    breathe::<2>
                },
            )));
            WasmMod::default().living_breathe(&mut Server, &mut event);
            OLDER_GUEST.set(None);
            assert_eq!(
                (event.can_breathe, event.consume, event.refill),
                (true, 0, 42)
            );
            assert_eq!(event.entity, entity);
        }
    });
}

#[test]
fn a_ping_before_revision_two_has_no_client_address() {
    let mut event = mod_api::ServerListPingEvent {
        protocol: 42,
        virtual_host: "example.test",
        address: "127.0.0.1",
        motd: &mut mod_api::Text::default(),
        favicon: &mut None,
        online: 3,
        max_players: 12,
        sample: &mut vec![],
        hide_players: false,
        cancelled: false,
    };
    OLDER_GUEST.set(Some((1, |sent| {
        let mut input = Reader::for_revision(sent, 1);
        assert_eq!(input.take::<i32>().unwrap(), 42);
        assert_eq!(input.take::<String>().unwrap(), "example.test");
        let motd = input.take::<mod_api::Text>().unwrap();
        assert_eq!(motd, mod_api::Text::default());
        let icon = input.take::<Option<Vec<u8>>>().unwrap();
        assert_eq!(input.take::<(i32, i32)>().unwrap(), (3, 12));
        let sample = input.take::<Vec<(String, u128)>>().unwrap();
        assert_eq!(input.take::<(bool, bool)>().unwrap(), (false, false));
        assert!(input.rest().is_empty());
        let mut answer = Writer::for_revision(1);
        answer.put(&mod_api::Flow::Continue);
        answer.put(&(42i32, 3i32, 12i32, true, false));
        answer.put(&motd);
        answer.put(&icon);
        answer.put(&sample);
        answer.into_bytes()
    })));
    let _ = WasmMod::default().server_list_ping(&mut guest::Guest, &mut event);
    OLDER_GUEST.set(None);
    assert!(event.hide_players);
    assert_eq!(event.address, "127.0.0.1");
}
