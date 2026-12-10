//! The game's permission query: the live operator levels the built-in handler reads, and the
//! gathering of nodes. A fake host stands in for the game; expected values are literals.

use super::native_permissions::{PermissionHost, QueryState, gathered_nodes, run_query_bool};
use super::permission_service::PermissionService;
use mod_api::{NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionValueType};

const ALICE: u128 = 0xa11ce; // online
const BOB: u128 = 0xb0b; // offline, level 3 in the operator list
const CAROL: u128 = 0xca401; // offline, not listed

fn boolean(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

struct FakeHost {
    service: PermissionService,
    state: QueryState,
    /// The live operator level of ALICE; nobody else is online.
    alice_level: u8,
}

impl PermissionHost for FakeHost {
    fn permission_parts(&mut self) -> (&mut PermissionService, &mut QueryState) {
        (&mut self.service, &mut self.state)
    }

    fn online_level(&self, uuid: u128) -> Option<u8> {
        (uuid == ALICE).then_some(self.alice_level)
    }
}

/// A host whose server has the Boolean nodes `a.staff` (level 2 grants it) and `a.flag`
/// (everyone), and the operator list `BOB` at level 3.
fn host() -> FakeHost {
    let state = QueryState::default();
    let mut service = PermissionService::new();
    service.set_level_source(state.level_source(|uuid| (uuid == BOB).then_some(3)));
    service
        .register_node(
            boolean("a.staff"),
            NodeDefault::Level(PermissionLevel::Gamemasters),
        )
        .unwrap();
    service
        .register_node(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All))
        .unwrap();
    service.finish_gathering();
    FakeHost {
        service,
        state,
        alice_level: 0,
    }
}

#[test]
fn the_built_in_handler_reads_an_online_players_live_level() {
    let mut host = host();
    host.alice_level = 2;
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.staff"), ALICE),
        Ok(true)
    );
    host.alice_level = 1;
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.staff"), ALICE),
        Ok(false)
    );
}

#[test]
fn an_offline_uuid_is_answered_from_the_operator_list_or_as_level_zero() {
    let mut host = host();
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.staff"), BOB),
        Ok(true)
    );
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.staff"), CAROL),
        Ok(false)
    );
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.flag"), CAROL),
        Ok(true)
    );
}

#[test]
fn a_live_level_wins_over_a_listed_one() {
    // Listed at level 3 in the operator list, but online with level 0 (an integrated host).
    let state = QueryState::default();
    let mut service = PermissionService::new();
    service.set_level_source(state.level_source(|_| Some(3)));
    service
        .register_node(
            boolean("a.staff"),
            NodeDefault::Level(PermissionLevel::Gamemasters),
        )
        .unwrap();
    service.finish_gathering();
    let mut host = FakeHost {
        service,
        state,
        alice_level: 0,
    };
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.staff"), ALICE),
        Ok(false)
    );
    // A UUID that is not on the server has no live level: the list answers.
    assert_eq!(
        run_query_bool(&mut host, &boolean("a.staff"), BOB),
        Ok(true)
    );
}

#[test]
fn a_node_two_mods_declare_fails_the_whole_gather_and_keeps_no_service() {
    let result = gathered_nodes(PermissionService::new(), |nodes| {
        assert_eq!(
            nodes.add(
                boolean("a.flag"),
                NodeDefault::Level(PermissionLevel::Admins)
            ),
            Ok(())
        );
        // The second mod's own call still gets the refusal.
        assert_eq!(
            nodes.add(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All)),
            Err(PermissionError::DuplicateNode)
        );
    });
    assert!(matches!(result, Err(PermissionError::DuplicateNode)));
}

#[test]
fn a_gather_that_panics_after_a_declaration_fails_and_keeps_no_service() {
    let result = gathered_nodes(PermissionService::new(), |nodes| {
        nodes
            .add(boolean("a.half"), NodeDefault::Level(PermissionLevel::All))
            .unwrap();
        panic!("a mod's gather failed");
    });
    assert!(matches!(result, Err(PermissionError::HandlerFailed)));
}

#[test]
fn distinct_nodes_gather_into_an_uninitialized_service() {
    let service = gathered_nodes(PermissionService::new(), |nodes| {
        for name in ["a.one", "a.two"] {
            assert_eq!(
                nodes.add(boolean(name), NodeDefault::Level(PermissionLevel::All)),
                Ok(())
            );
        }
    })
    .unwrap();
    // Not published until `finish_gathering`: it answers nothing yet.
    assert!(!service.is_initialized());
}
