//! Acceptance rows for the permission service: typed nodes, duplicates, unregistered queries,
//! contexts, online and offline UUIDs and initialization.

use super::permission_service::{LevelSource, PermissionService};
use mod_api::{
    NodeDefault, PermissionContext, PermissionError, PermissionLevel, PermissionNode,
    PermissionNodes, PermissionValue, PermissionValueType, Text,
};
use std::sync::Arc;

const ALICE: u128 = 0x1111; // online, an administrator
const BOB: u128 = 0x2222; // offline, a moderator in the operator list
const CAROL: u128 = 0x3333; // unknown to the server

fn boolean(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

fn integer(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Integer)
}

fn levels() -> LevelSource {
    Arc::new(|online, uuid| match (online, uuid) {
        (Some(ALICE), ALICE) => PermissionLevel::Admins,
        (None, BOB) => PermissionLevel::Moderators,
        _ => PermissionLevel::All,
    })
}

/// A service with the built-in handler answering, after gathering `nodes`.
fn ready(nodes: Vec<(PermissionNode, NodeDefault)>) -> PermissionService {
    let mut service = PermissionService::new();
    service.set_level_source(levels());
    for (node, default) in nodes {
        service.register_node(node, default).unwrap();
    }
    service.finish_gathering();
    service
}

#[test]
fn each_value_type_answers_its_declared_type() {
    let mut service = PermissionService::new();
    service
        .register_node(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All))
        .unwrap();
    service
        .register_node(
            integer("a.count"),
            NodeDefault::Value(PermissionValue::Integer(7)),
        )
        .unwrap();
    service
        .register_node(
            PermissionNode::new("a.label", PermissionValueType::String),
            NodeDefault::Value(PermissionValue::String("gold".into())),
        )
        .unwrap();
    service
        .register_node(
            PermissionNode::new("a.title", PermissionValueType::Text),
            NodeDefault::Value(PermissionValue::Text(Text::literal("Gold"))),
        )
        .unwrap();
    service.finish_gathering();

    assert_eq!(
        service.query(&boolean("a.flag"), None, CAROL, &[]),
        Ok(PermissionValue::Boolean(true))
    );
    assert_eq!(
        service.query(&integer("a.count"), None, CAROL, &[]),
        Ok(PermissionValue::Integer(7))
    );
    assert_eq!(
        service.query(
            &PermissionNode::new("a.label", PermissionValueType::String),
            None,
            CAROL,
            &[]
        ),
        Ok(PermissionValue::String("gold".into()))
    );
    assert_eq!(
        service.query(
            &PermissionNode::new("a.title", PermissionValueType::Text),
            None,
            CAROL,
            &[]
        ),
        Ok(PermissionValue::Text(Text::literal("Gold")))
    );
}

#[test]
fn the_same_name_with_two_types_is_two_nodes() {
    let mut service = PermissionService::new();
    service
        .register_node(boolean("a.x"), NodeDefault::Level(PermissionLevel::All))
        .unwrap();
    service
        .register_node(
            integer("a.x"),
            NodeDefault::Value(PermissionValue::Integer(3)),
        )
        .unwrap();
    service.finish_gathering();
    assert_eq!(
        service.query(&integer("a.x"), None, CAROL, &[]),
        Ok(PermissionValue::Integer(3))
    );
    assert_eq!(service.query_bool(&boolean("a.x"), None, CAROL), Ok(true));
}

#[test]
fn a_duplicate_typed_node_is_refused_and_the_first_default_stays() {
    let mut service = PermissionService::new();
    service.set_level_source(levels());
    service
        .register_node(
            boolean("a.flag"),
            NodeDefault::Level(PermissionLevel::Admins),
        )
        .unwrap();
    assert_eq!(
        service.register_node(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All)),
        Err(PermissionError::DuplicateNode)
    );
    service.finish_gathering();
    // Carol is an unknown player at level 0: the kept default (Admins) denies her.
    assert_eq!(
        service.query_bool(&boolean("a.flag"), None, CAROL),
        Ok(false)
    );
    // Alice is an administrator: she is granted.
    assert_eq!(
        service.query_bool(&boolean("a.flag"), Some(ALICE), ALICE),
        Ok(true)
    );
}

#[test]
fn an_unregistered_node_is_refused() {
    let mut service = ready(vec![(
        boolean("a.flag"),
        NodeDefault::Level(PermissionLevel::All),
    )]);
    assert_eq!(
        service.query_bool(&boolean("a.other"), None, CAROL),
        Err(PermissionError::Unregistered)
    );
    assert_eq!(
        service.query(&integer("a.flag"), None, CAROL, &[]),
        Err(PermissionError::Unregistered)
    );
}

#[test]
fn undeclared_contexts_are_passed_on_and_ignored_by_the_default() {
    let mut service = ready(vec![(
        boolean("a.flag"),
        NodeDefault::Level(PermissionLevel::All),
    )]);
    let contexts = [PermissionContext {
        key: "undeclared".into(),
        value: PermissionValue::Integer(9),
    }];
    assert_eq!(
        service.query(&boolean("a.flag"), None, CAROL, &contexts),
        Ok(PermissionValue::Boolean(true))
    );
}

#[test]
fn online_and_offline_uuids_are_answered_from_the_operator_levels() {
    let mut service = ready(vec![(
        boolean("a.staff"),
        NodeDefault::Level(PermissionLevel::Gamemasters),
    )]);
    assert_eq!(
        service.query_bool(&boolean("a.staff"), Some(ALICE), ALICE),
        Ok(true)
    );
    assert_eq!(
        service.query_bool(&boolean("a.staff"), None, BOB),
        Ok(false)
    );
    assert_eq!(
        service.query_bool(&boolean("a.staff"), None, CAROL),
        Ok(false)
    );
    let mut service = ready(vec![(
        boolean("a.mod"),
        NodeDefault::Level(PermissionLevel::Moderators),
    )]);
    assert_eq!(service.query_bool(&boolean("a.mod"), None, BOB), Ok(true));
}

#[test]
fn queries_and_late_declarations_are_refused_before_initialization() {
    let mut service = PermissionService::new();
    service
        .register_node(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All))
        .unwrap();
    assert_eq!(
        service.query_bool(&boolean("a.flag"), None, CAROL),
        Err(PermissionError::NotInitialized)
    );
    service.finish_gathering();
    assert_eq!(
        service.register_node(boolean("a.late"), NodeDefault::Level(PermissionLevel::All)),
        Err(PermissionError::InvalidInput)
    );
}

#[test]
fn closing_and_reopening_gathers_afresh() {
    let first = ready(vec![(
        boolean("a.flag"),
        NodeDefault::Level(PermissionLevel::All),
    )]);
    drop(first);
    let mut reopened = PermissionService::new();
    assert_eq!(
        reopened.query_bool(&boolean("a.flag"), None, CAROL),
        Err(PermissionError::NotInitialized)
    );
    reopened.finish_gathering();
    assert_eq!(
        reopened.query_bool(&boolean("a.flag"), None, CAROL),
        Err(PermissionError::Unregistered)
    );
}

#[test]
fn bad_names_and_mismatched_defaults_are_refused_and_keep_nothing() {
    let mut service = PermissionService::new();
    for name in ["", "a..b", "a b", ".a", "a.", &"x".repeat(257)] {
        assert_eq!(
            service.register_node(boolean(name), NodeDefault::Level(PermissionLevel::All)),
            Err(PermissionError::InvalidInput),
            "name {name:?}"
        );
    }
    assert_eq!(
        service.register_node(
            boolean("a.flag"),
            NodeDefault::Value(PermissionValue::Boolean(true))
        ),
        Err(PermissionError::WrongType)
    );
    assert_eq!(
        service.register_node(integer("a.count"), NodeDefault::Level(PermissionLevel::All)),
        Err(PermissionError::WrongType)
    );
    assert_eq!(
        service.register_node(
            integer("a.count"),
            NodeDefault::Value(PermissionValue::String("x".into()))
        ),
        Err(PermissionError::WrongType)
    );
    service.finish_gathering();
    assert_eq!(
        service.query_bool(&boolean("a.flag"), None, CAROL),
        Err(PermissionError::Unregistered)
    );
}

#[test]
fn too_many_or_badly_keyed_contexts_are_refused() {
    let mut service = ready(vec![(
        boolean("a.flag"),
        NodeDefault::Level(PermissionLevel::All),
    )]);
    let context = |key: &str| PermissionContext {
        key: key.into(),
        value: PermissionValue::Integer(1),
    };
    let too_many: Vec<_> = (0..33).map(|i| context(&format!("k{i}"))).collect();
    assert_eq!(
        service.query(&boolean("a.flag"), None, CAROL, &too_many),
        Err(PermissionError::InvalidInput)
    );
    assert_eq!(
        service.query(&boolean("a.flag"), None, CAROL, &[context("")]),
        Err(PermissionError::InvalidInput)
    );
}

#[test]
fn query_bool_refuses_a_non_boolean_node_before_the_handler() {
    let mut service = PermissionService::new();
    service
        .register_node(
            integer("a.count"),
            NodeDefault::Value(PermissionValue::Integer(2)),
        )
        .unwrap();
    service.finish_gathering();
    assert_eq!(
        service.query_bool(&integer("a.count"), None, CAROL),
        Err(PermissionError::WrongType)
    );
}

#[test]
fn the_collector_declares_nodes_like_register_node() {
    let mut service = PermissionService::new();
    let nodes: &mut dyn PermissionNodes = &mut service;
    nodes
        .add(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All))
        .unwrap();
    assert_eq!(
        nodes.add(boolean("a.flag"), NodeDefault::Level(PermissionLevel::All)),
        Err(PermissionError::DuplicateNode)
    );
    service.finish_gathering();
    assert_eq!(
        service.query_bool(&boolean("a.flag"), None, CAROL),
        Ok(true)
    );
}

#[test]
fn a_second_gathering_changes_nothing() {
    let mut service = ready(vec![(
        boolean("a.flag"),
        NodeDefault::Level(PermissionLevel::All),
    )]);
    // A join or a resource reload must not declare a node afterwards.
    service.finish_gathering();
    assert_eq!(
        service.register_node(boolean("a.late"), NodeDefault::Level(PermissionLevel::All)),
        Err(PermissionError::InvalidInput)
    );
    assert_eq!(
        service.query_bool(&boolean("a.flag"), None, CAROL),
        Ok(true)
    );
}

#[test]
fn a_nobody_node_is_false_for_everyone_including_administrators() {
    let mut service = ready(vec![(boolean("a.exempt"), NodeDefault::Nobody)]);
    // ALICE is online at level 3 (Admins), BOB is offline at level 1, CAROL is unknown at level 0.
    assert_eq!(
        service.query_bool(&boolean("a.exempt"), Some(ALICE), ALICE),
        Ok(false)
    );
    assert_eq!(
        service.query_bool(&boolean("a.exempt"), None, BOB),
        Ok(false)
    );
    assert_eq!(
        service.query_bool(&boolean("a.exempt"), None, CAROL),
        Ok(false)
    );
}

#[test]
fn nobody_is_only_a_default_for_boolean_nodes() {
    let mut service = PermissionService::new();
    assert_eq!(
        service.register_node(integer("a.count"), NodeDefault::Nobody),
        Err(PermissionError::WrongType)
    );
    assert_eq!(
        service.register_node(boolean("a.exempt"), NodeDefault::Nobody),
        Ok(())
    );
}
