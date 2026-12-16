//! `LevelHost::state_property` on the shared read views: a block Part answering
//! `block_signal` (reached through `LevelRef::signal`, from another block's reading) or
//! `fire_odds` (through `LevelRef::fire_odds`) can read its own state's properties, as
//! the hook docs and `state_property`'s own doc promise, instead of hitting the trait
//! default's `unimplemented!`.
use super::native_entity_refs::tests::with_game;
use horizon_core::geometry::Direction;
use mod_api::{self, BlockPart, BlockSignalEvent, FireOddsEvent, Hooks, LevelHost, Registrar};

/// A lever that gives 9 on the face it is mounted to and, flammable, burns only on that face:
/// both answers come from its `facing` property.
struct Facing;

fn mounted_face(level: &dyn LevelHost, state: mod_api::BlockState) -> Option<Direction> {
    match level.state_property(state, "facing")? {
        "north" => Some(Direction::South),
        "south" => Some(Direction::North),
        "east" => Some(Direction::West),
        "west" => Some(Direction::East),
        _ => None,
    }
}

#[mod_api::horizon_part]
impl BlockPart for Facing {
    fn block_signal(&self, level: &dyn LevelHost, event: &mut BlockSignalEvent) {
        if !event.direct && mounted_face(level, event.state) == Some(event.face) {
            event.signal = 9;
        }
    }
    fn fire_odds(&self, level: &dyn LevelHost, event: &mut FireOddsEvent) -> Option<(i32, i32)> {
        (mounted_face(level, event.state) == Some(event.face)).then_some((3, 4))
    }
}

struct FacingMod;

#[mod_api::__subscriptions]
impl Hooks for FacingMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let lever = r.block_key("minecraft:lever");
        r.block_part(lever, Facing);
    }
}

#[test]
#[ignore = "daily"]
fn a_part_reached_through_a_shared_read_reads_its_own_state_property() {
    use crate::game::api_values::TryIntoApi;
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("facing", Box::new(FacingMod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let lever = game
                .block_state_id("minecraft:lever[face=wall,facing=east,powered=false]")
                .unwrap();
            game.world.set(1, 65, 1, lever).unwrap();
            let level = game.level("minecraft:overworld").unwrap();

            // A wall lever facing east hangs on the block west of it: its west face.
            // The block at x=0 reads it from the east (`direction` East from x=0).
            assert_eq!(
                level.signal(game, [1, 65, 1], Direction::East),
                Some(9),
                "the part read facing=east and answered on its mounted face"
            );
            assert_eq!(
                level.signal(game, [1, 65, 1], Direction::West),
                Some(0),
                "the other face keeps the unpowered lever's 0"
            );

            let lever = lever.try_into_api().unwrap();
            assert_eq!(
                level.fire_odds(game, [1, 65, 1], lever, Direction::West),
                Ok((3, 4)),
                "fire_odds' view reads facing too"
            );
            assert_eq!(
                level.fire_odds(game, [1, 65, 1], lever, Direction::North),
                Ok((0, 0))
            );
        })
    });
}
