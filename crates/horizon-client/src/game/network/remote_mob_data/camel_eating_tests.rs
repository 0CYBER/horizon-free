use super::apply;
use horizon_client::{
    lan::data::SyncData,
    mobs::{Mob, MobTypes},
};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    entity_data::{Value, serializer as s},
    registry::Builtin,
};
use std::{fs, sync::Arc};

/// `AbstractHorse.DATA_ID_FLAGS`' eating bit, which `Camel` and `CamelHusk`
/// inherit: a client sees them start and stop grazing.
#[test]
fn a_camels_and_a_camel_husks_grazing_reaches_a_client() {
    let root = std::env::temp_dir().join(format!("horizon-camel-eating-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let write = |name: &str, text: String| fs::write(root.join(name), text).unwrap();
    write(
        "entity-types.json",
        r#"{"minecraft:camel": {}, "minecraft:camel_husk": {}}"#.into(),
    );
    write(
        "entity-models.json",
        r#"{"minecraft:camel#main": {}, "minecraft:camel_husk#main": {}}"#.into(),
    );
    write(
        "attributes.json",
        format!(
            r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
            horizon_core::version::DATA_VERSION
        ),
    );
    let mut types = MobTypes::load(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    for name in ["minecraft:camel", "minecraft:camel_husk"] {
        let kind = Arc::new(types.types.remove(name).unwrap());
        let mut host = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        let mut client = Mob::new(1, kind, Vec3::ZERO, 0.0);
        for (eating, tame) in [(true, false), (false, true), (false, false)] {
            host.extra.flag = eating;
            host.extra.tame = tame;
            let (mut meta, mut defaults) = (Vec::new(), Vec::new());
            super::super::lan::mob_meta_sync(
                &host,
                &SyncData::empty(),
                Vec::new(),
                None,
                0,
                &mut meta,
                &mut defaults,
            );
            assert!(defaults.contains(&(18, s::BYTE, Value::Byte(0))), "{name}");
            let flags = meta.iter().find(|entry| entry.0 == 18).cloned();
            let value = if eating { 16 } else { 2 };
            let expected = (eating || tame).then_some((18, s::BYTE, Value::Byte(value)));
            assert_eq!(flags, expected, "{name}, eating: {eating}, tame: {tame}");
            // A value back at its default is sent as that default.
            let sent = flags.unwrap_or((18, s::BYTE, Value::Byte(0)));
            apply(&mut client, &[sent], &Builtin::default(), 0);
            assert_eq!(client.extra.flag, eating, "{name} on the client");
        }
    }
}
