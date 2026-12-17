use super::*;
use mod_api::prelude::*;

/// A server whose upgrades mark what they were given: an entity gains `upgraded_from` (and is refused as upgraded
/// too deep from version 100), a block entity is refused as given too deep.
struct World;

/// The mock upgrade both `data_fix` forwarders share: the version refusals by name, then the
/// kind and the from-version marked into the data.
fn data_fix_mock(
    kind: mod_api::DataKind,
    mut nbt: mod_api::Compound,
    from_version: i32,
    to_version: i32,
) -> Result<mod_api::Compound, mod_api::DataFixError> {
    if to_version != horizon_core::version::DATA_VERSION {
        return Err(mod_api::DataFixError::TargetNotCurrent(to_version));
    }
    if from_version < 0 {
        return Err(mod_api::DataFixError::Upgrade(
            mod_api::NbtUpgradeError::NegativeVersion(from_version),
        ));
    }
    let tag = match kind {
        mod_api::DataKind::ItemStack => "item_stack",
        _ => "other",
    };
    nbt.insert("kind".into(), mod_api::Tag::String(tag.into()));
    nbt.insert("upgraded_from".into(), mod_api::Tag::Int(from_version));
    Ok(nbt)
}

impl mod_api::Host for World {}
mod_api::impl_host_areas!(World, except(world_edit));
impl WorldEditHost for World {
    fn data_fix(
        &self,
        kind: mod_api::DataKind,
        nbt: mod_api::Compound,
        from_version: i32,
        to_version: i32,
    ) -> Result<mod_api::Compound, mod_api::DataFixError> {
        data_fix_mock(kind, nbt, from_version, to_version)
    }
}
impl mod_api::ServerHost for World {}
impl mod_api::ClientHost for World {}
mod_api::impl_client_host_areas!(World);
mod_api::impl_server_host_areas!(World, except(world_edit));
impl WorldEditServerHost for World {
    fn data_fix(
        &self,
        kind: mod_api::DataKind,
        nbt: mod_api::Compound,
        from_version: i32,
        to_version: i32,
    ) -> Result<mod_api::Compound, mod_api::DataFixError> {
        data_fix_mock(kind, nbt, from_version, to_version)
    }
    fn upgrade_entity_nbt(
        &self,
        data_version: i32,
        mut nbt: mod_api::Compound,
    ) -> Result<mod_api::Compound, mod_api::NbtUpgradeError> {
        if data_version == 100 {
            return Err(mod_api::NbtUpgradeError::UpgradedTooDeep);
        }
        nbt.insert("upgraded_from".into(), mod_api::Tag::Int(data_version));
        Ok(nbt)
    }
    fn upgrade_block_entity_nbt(
        &self,
        data_version: i32,
        _: mod_api::Compound,
    ) -> Result<mod_api::Compound, mod_api::NbtUpgradeError> {
        Err(if data_version < 0 {
            mod_api::NbtUpgradeError::NegativeVersion(data_version)
        } else {
            mod_api::NbtUpgradeError::TooDeep
        })
    }
}

#[test]
fn datafix_upgrades_round_trip_the_data_and_the_typed_refusals() {
    // The platform phase this scope sets is process-wide state another test may not have installed yet.
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let world = World;
    let mut frame = boundary::Frame::default();
    frame.set_server_host(&world);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: world and its frame remain live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let mut villager = mod_api::Compound::new();
    villager.insert(
        "id".into(),
        mod_api::Tag::String("minecraft:villager".into()),
    );
    let mut expected = villager.clone();
    expected.insert("upgraded_from".into(), mod_api::Tag::Int(1900));
    assert_eq!(
        guest::Guest.upgrade_entity_nbt(1900, villager.clone()),
        Ok(expected)
    );
    assert_eq!(
        guest::Guest.upgrade_entity_nbt(100, villager.clone()),
        Err(mod_api::NbtUpgradeError::UpgradedTooDeep)
    );
    assert_eq!(
        guest::Guest.upgrade_block_entity_nbt(-1, villager.clone()),
        Err(mod_api::NbtUpgradeError::NegativeVersion(-1))
    );
    assert_eq!(
        guest::Guest.upgrade_block_entity_nbt(1900, villager.clone()),
        Err(mod_api::NbtUpgradeError::TooDeep)
    );
    let mut expected_item = villager.clone();
    expected_item.insert("kind".into(), mod_api::Tag::String("item_stack".into()));
    expected_item.insert("upgraded_from".into(), mod_api::Tag::Int(3700));
    let current = horizon_core::version::DATA_VERSION;
    // The kept server forwarder (`ServerHost::data_fix`) and the new both-sides one
    // (`Host::data_fix`) reach the same mock upgrade on the server frame.
    assert_eq!(
        WorldEditServerHost::data_fix(
            &guest::Guest,
            mod_api::DataKind::ItemStack,
            villager.clone(),
            3700,
            current
        ),
        Ok(expected_item.clone())
    );
    assert_eq!(
        WorldEditHost::data_fix(
            &guest::Guest,
            mod_api::DataKind::ItemStack,
            villager.clone(),
            3700,
            current
        ),
        Ok(expected_item.clone())
    );
    assert_eq!(
        WorldEditServerHost::data_fix(
            &guest::Guest,
            mod_api::DataKind::ItemStack,
            villager.clone(),
            3700,
            current + 1
        ),
        Err(mod_api::DataFixError::TargetNotCurrent(current + 1))
    );
    assert_eq!(
        WorldEditHost::data_fix(
            &guest::Guest,
            mod_api::DataKind::ItemStack,
            villager.clone(),
            -1,
            current
        ),
        Err(mod_api::DataFixError::Upgrade(
            mod_api::NbtUpgradeError::NegativeVersion(-1)
        ))
    );
    // Client-side host frame (no server host) serves `data_fix` too.
    let mut client_frame = boundary::Frame::default();
    client_frame.set_client_host(&world);
    let mut client_cx = boundary::Cx::default();
    client_cx.frames.push(client_frame);
    let client_cx = std::cell::RefCell::new(client_cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: world and its client frame remain live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *client_cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    assert_eq!(
        WorldEditHost::data_fix(
            &guest::Guest,
            mod_api::DataKind::ItemStack,
            villager,
            3700,
            current
        ),
        Ok(expected_item)
    );
    guest::set_transport(None);
}
