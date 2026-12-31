use super::apply;
use horizon_client::{
    lan::data::SyncData,
    mobs::{Mob, MobTypes},
};
use horizon_protocol::{
    entity_data::{Value, serializer as s},
    registry::Builtin,
};
use std::{fs, sync::Arc};

#[test]
fn no_gravity_metadata_syncs_mob_and_resets_default() {
    let root = std::env::temp_dir().join(format!("horizon-no-gravity-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("entity-types.json"), r#"{"minecraft:pig": {}}"#).unwrap();
    fs::write(
        root.join("entity-models.json"),
        r#"{"minecraft:pig#main": {}}"#,
    )
    .unwrap();
    fs::write(
        root.join("attributes.json"),
        format!(
            r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
            horizon_core::version::DATA_VERSION
        ),
    )
    .unwrap();
    let mut types = MobTypes::load(&root).unwrap();
    fs::remove_dir_all(root).unwrap();
    let pig_type = Arc::new(types.types.remove("minecraft:pig").unwrap());

    let mut host_mob = Mob::new(1, pig_type.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
    let sync = SyncData::empty();
    let builtin = Builtin::default();
    let (mut meta, mut defaults) = (Vec::new(), Vec::new());

    host_mob.no_gravity = true;
    super::entity_meta::mob_meta_sync(
        &host_mob,
        &sync,
        Vec::new(),
        None,
        0,
        &mut meta,
        &mut defaults,
    );
    assert!(meta.contains(&(5, s::BOOLEAN, Value::Bool(true))));
    assert!(defaults.contains(&(5, s::BOOLEAN, Value::Bool(false))));

    let mut client_mob = Mob::new(1, pig_type, horizon_core::geometry::Vec3::ZERO, 0.0);
    assert!(!client_mob.no_gravity);
    assert!(client_mob.gravity() > 0.0);
    apply(&mut client_mob, &meta, &builtin, 0);
    assert!(client_mob.no_gravity);
    assert_eq!(client_mob.gravity(), 0.0);

    host_mob.no_gravity = false;
    meta.clear();
    defaults.clear();
    super::entity_meta::mob_meta_sync(
        &host_mob,
        &sync,
        Vec::new(),
        None,
        0,
        &mut meta,
        &mut defaults,
    );
    assert!(!meta.iter().any(|(i, _, _)| *i == 5));
    assert!(defaults.contains(&(5, s::BOOLEAN, Value::Bool(false))));

    apply(
        &mut client_mob,
        &[(5, s::BOOLEAN, Value::Bool(false))],
        &builtin,
        0,
    );
    assert!(!client_mob.no_gravity);
    assert!(client_mob.gravity() > 0.0);
}
