use super::FakeHost;
use crate::prelude::BlockEntitiesHost;
use crate::{BlockEntityError, Compound, HostTransaction, ServerHost, Tag};

fn compound<const N: usize>(fields: [(&str, Tag); N]) -> Compound {
    fields
        .into_iter()
        .map(|(key, tag)| (key.into(), tag))
        .collect()
}

#[test]
fn merge_and_replace_change_a_block_entitys_data_as_the_game_does() {
    let mut host = FakeHost::new();
    let level = host.level.level();
    host.level.block_entity([0, 64, 0]);
    let tank = host.block_entity(level, [0, 64, 0]).unwrap();
    assert_eq!(tank.data(&host), Some(Compound::new()));

    let gas = |amount| Tag::Compound(compound([("amount", Tag::Int(amount))]));
    let first = compound([("gas", gas(5)), ("name", Tag::Int(1)), ("x", Tag::Int(9))]);
    assert_eq!(tank.merge_data(&mut host, first), Ok(true));
    let kind = compound([("kind", Tag::Int(2))]);
    let second = compound([("gas", Tag::Compound(kind))]);
    assert_eq!(tank.merge_data(&mut host, second.clone()), Ok(true));
    assert_eq!(tank.merge_data(&mut host, second), Ok(false));
    let merged = compound([("amount", Tag::Int(5)), ("kind", Tag::Int(2))]);
    assert_eq!(
        tank.data(&host),
        Some(compound([
            ("gas", Tag::Compound(merged)),
            ("name", Tag::Int(1)),
        ]))
    );

    let only = compound([("gas", gas(7))]);
    assert_eq!(tank.replace_data(&mut host, only.clone()), Ok(true));
    assert_eq!(tank.data(&host), Some(only.clone()));
    assert_eq!(host.level.block_entity_at([0, 64, 0]).unwrap().data, only);
}

#[test]
fn an_abort_puts_the_data_back_and_a_removed_block_entity_is_stale() {
    let mut host = FakeHost::new();
    let level = host.level.level();
    host.level.block_entity([0, 64, 0]);
    let tank = host.block_entity(level, [0, 64, 0]).unwrap();
    let server: &mut dyn ServerHost = &mut host;
    let _: Result<(), ()> = server.transaction(|host, _| {
        let written = compound([("energy", Tag::Int(3))]);
        assert_eq!(tank.merge_data(host, written), Ok(true));
        Err(())
    });
    assert_eq!(tank.data(&host), Some(Compound::new()));

    let mut deep = Tag::Int(0);
    for _ in 0..512 {
        deep = Tag::Compound(compound([("d", deep)]));
    }
    let deep = compound([("d", deep)]);
    assert_eq!(tank.merge_data(&mut host, deep), Ok(false));

    host.level.remove_block_entity([0, 64, 0]);
    assert_eq!(tank.data(&host), None);
    assert_eq!(
        tank.merge_data(&mut host, Compound::new()),
        Err(BlockEntityError::Stale)
    );
}

#[test]
fn a_handle_to_a_removed_block_entity_stays_stale_when_another_takes_its_place() {
    let mut host = FakeHost::new();
    let level = host.level.level();
    host.level.block_entity([0, 64, 0]);
    let old = host.block_entity(level, [0, 64, 0]).unwrap();
    host.level.remove_block_entity([0, 64, 0]);
    host.level.block_entity([0, 64, 0]);
    let new = host.block_entity(level, [0, 64, 0]).unwrap();

    let written = compound([("energy", Tag::Int(3))]);
    assert_eq!(old.data(&host), None);
    assert_eq!(
        old.merge_data(&mut host, written.clone()),
        Err(BlockEntityError::Stale)
    );
    assert_eq!(new.merge_data(&mut host, written.clone()), Ok(true));
    assert_eq!(new.data(&host), Some(written));
}
