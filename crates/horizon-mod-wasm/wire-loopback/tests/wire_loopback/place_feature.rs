//! `LevelRef::place_feature` and `LevelRef::place_placed_feature` across native and wasm Wire,
//! including every `PlaceFeatureRefusal` variant and no-backend refusal.
use super::*;
use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
use mod_api::prelude::*;
use mod_api::{LevelRef, PlaceFeatureRefusal};

#[derive(Default)]
struct FeatureHost {
    configured_calls: Vec<(LevelRef, String, [i32; 3])>,
    placed_calls: Vec<(LevelRef, String, [i32; 3])>,
}

impl mod_api::Backend for FeatureHost {}
mod_api::impl_backend_areas!(FeatureHost);

impl mod_api::BackendMut for FeatureHost {}
mod_api::impl_backend_mut_areas!(FeatureHost, except(level_features));

fn respond(feature: &str) -> Result<bool, PlaceFeatureRefusal> {
    match feature {
        "test:ok" => Ok(true),
        "test:no_room" => Ok(false),
        "test:stale" => Err(PlaceFeatureRefusal::Stale),
        "test:client" => Err(PlaceFeatureRefusal::Client),
        "test:not_in_place" => Err(PlaceFeatureRefusal::NotInPlace),
        "test:not_loaded" => Err(PlaceFeatureRefusal::NotLoaded),
        "test:biome_filter" => Err(PlaceFeatureRefusal::BiomeFilter),
        _ => Err(PlaceFeatureRefusal::UnknownFeature),
    }
}

impl LevelFeaturesBackendMut for FeatureHost {
    fn level_place_feature(
        &mut self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.configured_calls.push((level, feature.to_owned(), pos));
        respond(feature)
    }

    fn level_place_placed_feature(
        &mut self,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.placed_calls.push((level, feature.to_owned(), pos));
        respond(feature)
    }
}

impl mod_api::Host for FeatureHost {
    fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
        Some(mod_api::BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(FeatureHost);

impl mod_api::ServerHost for FeatureHost {
    fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
        Some(mod_api::BackendMutRef::of(self))
    }
}
mod_api::impl_server_host_areas!(FeatureHost);

struct NoBackendHost;
impl mod_api::Host for NoBackendHost {}
mod_api::impl_host_areas!(NoBackendHost);
impl mod_api::ServerHost for NoBackendHost {}
mod_api::impl_server_host_areas!(NoBackendHost);

#[test]
fn place_feature_and_place_placed_feature_round_trip_all_variants() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let epoch = mod_api::WorldEpoch::new(11);
    let level = LevelRef::new(epoch, mod_api::DimensionKey::OVERWORLD);

    let cases: [(&str, Result<bool, PlaceFeatureRefusal>); 8] = [
        ("test:ok", Ok(true)),
        ("test:no_room", Ok(false)),
        ("test:stale", Err(PlaceFeatureRefusal::Stale)),
        ("test:client", Err(PlaceFeatureRefusal::Client)),
        ("test:not_in_place", Err(PlaceFeatureRefusal::NotInPlace)),
        ("test:not_loaded", Err(PlaceFeatureRefusal::NotLoaded)),
        ("test:unknown", Err(PlaceFeatureRefusal::UnknownFeature)),
        ("test:biome_filter", Err(PlaceFeatureRefusal::BiomeFilter)),
    ];

    // Native dispatch.
    let mut native = FeatureHost::default();
    for (id, expected) in cases {
        assert_eq!(level.place_feature(&mut native, id, [1, 64, -2]), expected);
        assert_eq!(
            level.place_placed_feature(&mut native, id, [3, 65, -4]),
            expected
        );
    }
    assert_eq!(native.configured_calls.len(), cases.len());
    assert_eq!(native.placed_calls.len(), cases.len());

    // No backend refuses as Client.
    let mut empty = NoBackendHost;
    assert_eq!(
        level.place_feature(&mut empty, "test:ok", [0, 64, 0]),
        Err(PlaceFeatureRefusal::Client)
    );
    assert_eq!(
        level.place_placed_feature(&mut empty, "test:ok", [0, 64, 0]),
        Err(PlaceFeatureRefusal::Client)
    );

    // Wasm Wire dispatch.
    let mut world = FeatureHost::default();
    let mut frame = boundary::Frame::default();
    frame.set_server_host_mut(&mut world);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: world and frame live through this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let host = &mut guest::Guest;
    for (id, expected) in cases {
        assert_eq!(level.place_feature(host, id, [1, 64, -2]), expected);
        assert_eq!(level.place_placed_feature(host, id, [3, 65, -4]), expected);
    }
    guest::set_transport(None);
    assert_eq!(world.configured_calls.len(), cases.len());
    assert_eq!(world.placed_calls.len(), cases.len());
    assert_eq!(
        world.configured_calls[0],
        (level, "test:ok".to_owned(), [1, 64, -2])
    );
    assert_eq!(
        world.placed_calls[0],
        (level, "test:ok".to_owned(), [3, 65, -4])
    );
}
