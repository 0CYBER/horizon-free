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
