use super::*;
use mod_api::__private::game::BackendRefOf;
use mod_api::prelude::*;
use mod_api::{GenerateRefusal, GeneratedSection, LevelRef};

struct World;
impl mod_api::Backend for World {}
mod_api::impl_backend_areas!(World, except(levels));
impl mod_api::prelude::LevelsClientBackend for World {}
impl LevelsBackend for World {
    fn level_generate_chunk(
        &self,
        _: LevelRef,
        chunk: [i32; 2],
        seed: Option<i64>,
    ) -> Result<Vec<GeneratedSection>, GenerateRefusal> {
        match seed {
            Some(0) => Err(GenerateRefusal::SeedUnsupported),
            _ => Ok(vec![GeneratedSection::new(
                chunk[0],
                Vec::new(),
                vec![format!("minecraft:plains{}", seed.unwrap_or(-1))],
            )]),
        }
    }
}
impl mod_api::Host for World {
    fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
        Some(mod_api::BackendRef::of(self))
    }
}
mod_api::impl_host_areas!(World);

#[test]
fn a_generated_chunk_and_its_refusal_cross_the_wire() {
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
    let level = LevelRef::new(
        mod_api::WorldEpoch::new(1),
        mod_api::DimensionKey::OVERWORLD,
    );
    let host = &guest::Guest;
    let sections = level.generate_chunk(host, [5, -2], Some(7)).unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].section_y, 5);
    assert_eq!(sections[0].biomes, ["minecraft:plains7"]);
    assert_eq!(
        level.generate_chunk(host, [0, 0], None).unwrap()[0].biomes,
        ["minecraft:plains-1"]
    );
    assert_eq!(
        level.generate_chunk(host, [0, 0], Some(0)),
        Err(GenerateRefusal::SeedUnsupported)
    );
    guest::set_transport(None);
}
