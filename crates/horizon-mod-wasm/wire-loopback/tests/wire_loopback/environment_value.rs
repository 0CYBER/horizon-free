use super::*;
use mod_api::__private::game::BackendRefOf;
use mod_api::prelude::*;
use mod_api::{EnvironmentValue, MoonPhase};

const VALUES: [(&str, EnvironmentValue); 6] = [
    ("gameplay/water_evaporates", EnvironmentValue::Bool(true)),
    ("gameplay/eyeblossom_open", EnvironmentValue::TriState(None)),
    ("visual/sun_angle", EnvironmentValue::Float(90.5)),
    ("visual/sky_color", EnvironmentValue::Rgb([0.25, 0.5, 1.0])),
    (
        "visual/cloud_color",
        EnvironmentValue::Rgba([1.0, 0.5, 0.25, 0.75]),
    ),
    (
        "visual/moon_phase",
        EnvironmentValue::MoonPhase(MoonPhase::WaxingGibbous),
    ),
];

struct World;
impl mod_api::Backend for World {}
mod_api::impl_backend_areas!(World, except(levels));
impl mod_api::prelude::LevelsClientBackend for World {}
impl LevelsBackend for World {
    fn level_environment_value(
        &self,
        _level: mod_api::LevelRef,
        attribute: &str,
        pos: [f64; 3],
    ) -> Option<EnvironmentValue> {
        assert_eq!(pos, [8.5, 64.0, -8.5]);
        let (_, value) = VALUES.into_iter().find(|(id, _)| *id == attribute)?;
        Some(value)
    }
}
impl mod_api::Host for World {
    fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
        Some(mod_api::BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(World);

#[test]
fn every_kind_of_environment_value_crosses_from_the_host() {
    // The platform phase this scope sets is process-wide state another test may not have installed yet.
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let world = World;
    let mut frame = boundary::Frame::default();
    frame.set_host(&world);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: world and its frame remain live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let level = mod_api::LevelRef::new(
        mod_api::WorldEpoch::new(7),
        mod_api::DimensionKey::OVERWORLD,
    );
    let read = |id: &str| level.environment_value(&guest::Guest, id, [8.5, 64.0, -8.5]);
    for (id, value) in VALUES {
        assert_eq!(read(id), Some(value));
    }
    assert_eq!(read("audio/background_music"), None);
    guest::set_transport(None);
}
