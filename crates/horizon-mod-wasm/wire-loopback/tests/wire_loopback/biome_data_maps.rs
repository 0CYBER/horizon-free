use super::*;
use mod_api::__private::game::BackendRefOf;
use mod_api::prelude::KeysHost;
use mod_api::{
    Backend, BackendRef, BiomeKey, BiomeKeyError, DataMap, DataMapContext, DataMapError, Host,
    Identifier, Tag, data_map_context,
};
struct Biomes {
    keys: mod_api::__private::BiomeKeys,
    value: &'static str,
}
impl Host for Biomes {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(Biomes, except(keys));
impl mod_api::prelude::KeysHost for Biomes {
    fn biome_key(&self, id: &str) -> Option<BiomeKey> {
        self.keys.key(id)
    }
}
impl Backend for Biomes {}
mod_api::impl_backend_areas!(Biomes, except(keys, data_maps));
impl mod_api::prelude::KeysBackend for Biomes {
    fn biome_key_id(&self, key: BiomeKey) -> Result<String, BiomeKeyError> {
        self.keys.id(key).map(str::to_owned)
    }
}
impl mod_api::prelude::DataMapsBackend for Biomes {
    fn data_map_value(
        &self,
        registry: &str,
        entry: &str,
        map: &str,
    ) -> Result<Option<Tag>, DataMapError> {
        assert_eq!(registry, "minecraft:worldgen/biome");
        assert_eq!(map, "neoforge:villager_types");
        Ok((entry == "minecraft:plains").then(|| {
            Tag::Compound(std::collections::BTreeMap::from([(
                "villager_type".into(),
                Tag::String(self.value.into()),
            )]))
        }))
    }
    fn data_map_registry(&self, registry: &str, map: &str) -> Result<Identifier, DataMapError> {
        let canonical = Identifier::parse(registry).map_err(|_| DataMapError::UnknownType)?;
        if canonical.to_string() == "minecraft:worldgen/biome" && map == "neoforge:villager_types" {
            Ok(canonical)
        } else {
            Err(DataMapError::UnknownType)
        }
    }
    fn data_map_contains_entry(&self, registry: &str, entry: &str) -> Result<bool, DataMapError> {
        Ok(registry == "minecraft:worldgen/biome"
            && matches!(entry, "minecraft:plains" | "minecraft:desert"))
    }
    fn data_map_tag_members(
        &self,
        registry: &str,
        tag: &str,
    ) -> Result<Option<Vec<Identifier>>, DataMapError> {
        Ok(match (registry, tag) {
            ("minecraft:worldgen/biome", "test:overworld") => Some(vec![
                Identifier::parse("minecraft:desert").unwrap(),
                Identifier::parse("minecraft:plains").unwrap(),
            ]),
            ("minecraft:worldgen/biome", "test:empty") => Some(Vec::new()),
            _ => None,
        })
    }
}
// A client or a server before world data installation: no registry or maps.
struct Unavailable;
impl Host for Unavailable {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(Unavailable, except(keys));
impl mod_api::prelude::KeysHost for Unavailable {
    fn biome_key(&self, _: &str) -> Option<BiomeKey> {
        None
    }
}
impl Backend for Unavailable {}
mod_api::impl_backend_areas!(Unavailable, except(keys, data_maps));
impl mod_api::prelude::KeysBackend for Unavailable {
    fn biome_key_id(&self, _: BiomeKey) -> Result<String, BiomeKeyError> {
        Err(BiomeKeyError::Unavailable)
    }
}
impl mod_api::prelude::DataMapsBackend for Unavailable {
    fn data_map_value(&self, _: &str, _: &str, _: &str) -> Result<Option<Tag>, DataMapError> {
        Err(DataMapError::Unavailable)
    }
    fn data_map_registry(&self, _: &str, _: &str) -> Result<Identifier, DataMapError> {
        Err(DataMapError::Unavailable)
    }
    fn data_map_contains_entry(&self, _: &str, _: &str) -> Result<bool, DataMapError> {
        Err(DataMapError::Unavailable)
    }
    fn data_map_tag_members(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<Vec<Identifier>>, DataMapError> {
        Err(DataMapError::Unavailable)
    }
}

struct VillagerTypes;
impl DataMap for VillagerTypes {
    type Entry = BiomeKey;
    type Value = Tag;
    fn id(&self) -> &str {
        "neoforge:villager_types"
    }
    fn decode(&self, value: &Tag) -> Option<Tag> {
        Some(value.clone())
    }
}
fn assert_biomes(host: &dyn Host, value: &str) {
    let plains = host.biome_key("minecraft:plains").unwrap();
    assert_eq!(plains.id(host), Ok("minecraft:plains".into()));
    assert_eq!(host.biome_key("test:nope"), None);
    assert_eq!(
        plains.data(host, &VillagerTypes),
        Ok(Some(Tag::Compound(std::collections::BTreeMap::from([(
            "villager_type".into(),
            Tag::String(value.into())
        )]))))
    );
    assert_eq!(
        host.biome_key("minecraft:desert")
            .unwrap()
            .data(host, &VillagerTypes),
        Ok(None)
    );
    let id = |s: &str| Identifier::parse(s).unwrap();
    assert_eq!(
        data_map_context(host, "minecraft:worldgen/biome", "test:unknown").err(),
        Some(DataMapError::UnknownType)
    );
    let ctx = data_map_context(host, "worldgen/biome", "neoforge:villager_types").expect("context");
    let biomes = id("minecraft:worldgen/biome");
    assert_eq!(ctx.registry(), &biomes);
    assert!(ctx.contains_entry(&biomes, &id("minecraft:plains")));
    assert!(!ctx.contains_entry(&biomes, &id("test:nope")));
    assert_eq!(
        ctx.tag_members(&biomes, &id("test:overworld")),
        Some(vec![id("minecraft:desert"), id("minecraft:plains")])
    );
    assert_eq!(ctx.tag_members(&biomes, &id("test:empty")), Some(vec![]));
    assert_eq!(ctx.tag_members(&biomes, &id("test:unbound")), None);
    assert_eq!(
        ctx.holder_set(&biomes, &Tag::String("#test:overworld".into())),
        Some(vec![id("minecraft:desert"), id("minecraft:plains")])
    );
    assert_eq!(
        ctx.holder_set(&biomes, &Tag::String("#test:unbound".into())),
        None
    );
    assert_eq!(
        ctx.holder_set(&biomes, &Tag::String("minecraft:plains".into())),
        Some(vec![id("minecraft:plains")])
    );
}
#[test]
fn biome_data_maps_native_and_wire_loopback() {
    mod_api::__private::initialize().unwrap();
    mod_api::testing::with_mods(vec![].into(), || {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        for value in ["minecraft:plains", "minecraft:savanna"] {
            let host = Biomes {
                keys: mod_api::__private::BiomeKeys::new(
                    1,
                    ["minecraft:plains", "minecraft:desert"],
                ),
                value,
            };
            assert_biomes(&host, value);
            let mut frame = boundary::Frame::default();
            frame.set_host(&host);
            let mut cx = boundary::Cx::default();
            cx.frames.push(frame);
            let cx = std::cell::RefCell::new(cx);
            guest::set_transport(Some(Rc::new(move |id, bytes| {
                let mut out = Writer::new();
                unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
                out.into_bytes()
            })));
            assert_biomes(&guest::Guest, value);
            // World A remains alive while its token is sent to receiving world B.
            let other = Biomes {
                keys: mod_api::__private::BiomeKeys::new(2, ["minecraft:plains"]),
                value,
            };
            let foreign = other.biome_key("minecraft:plains").unwrap();
            assert_eq!(foreign.id(&host), Err(BiomeKeyError::WrongGeneration));
            assert_eq!(
                foreign.id(&guest::Guest),
                Err(BiomeKeyError::WrongGeneration)
            );
            assert_eq!(
                foreign.data(&host, &VillagerTypes),
                Err(DataMapError::InvalidKey)
            );
            assert_eq!(
                foreign.data(&guest::Guest, &VillagerTypes),
                Err(DataMapError::InvalidKey)
            );
            let expired = {
                let old = mod_api::__private::BiomeKeys::new(3, ["minecraft:plains"]);
                old.key("minecraft:plains").unwrap()
            };
            assert_eq!(
                expired.id(&guest::Guest),
                Err(BiomeKeyError::WrongGeneration)
            );
            assert_eq!(
                expired.data(&guest::Guest, &VillagerTypes),
                Err(DataMapError::InvalidKey)
            );
            let key = host.biome_key("minecraft:plains").unwrap();
            assert_eq!(
                key.data(&Unavailable, &VillagerTypes),
                Err(DataMapError::Unavailable)
            );
            assert_eq!(
                data_map_context(
                    &Unavailable,
                    "minecraft:worldgen/biome",
                    "neoforge:villager_types"
                )
                .err(),
                Some(DataMapError::Unavailable)
            );
            let mut frame = boundary::Frame::default();
            frame.set_host(&Unavailable);
            let mut cx = boundary::Cx::default();
            cx.frames.push(frame);
            let cx = std::cell::RefCell::new(cx);
            guest::set_transport(Some(Rc::new(move |id, bytes| {
                let mut out = Writer::new();
                unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
                out.into_bytes()
            })));
            assert_eq!(guest::Guest.biome_key("minecraft:plains"), None);
            assert_eq!(key.id(&guest::Guest), Err(BiomeKeyError::Unavailable));
            assert_eq!(
                key.data(&guest::Guest, &VillagerTypes),
                Err(DataMapError::Unavailable)
            );
            assert_eq!(
                data_map_context(
                    &guest::Guest,
                    "minecraft:worldgen/biome",
                    "neoforge:villager_types"
                )
                .err(),
                Some(DataMapError::Unavailable)
            );
            guest::set_transport(None);
        }
    });
}
