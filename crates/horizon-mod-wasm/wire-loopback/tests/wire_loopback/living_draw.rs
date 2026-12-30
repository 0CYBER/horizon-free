//! `BlockEntityDrawContext::draw_living` and `WorldDrawContext::draw_living` from a wasm mod reach the draw
//! with the entity, pose and placement whole, and each refusal comes back by name (#30479).
use super::*;
use mod_api::{
    BlockEntityDrawContext, Compound, EntityRef, GuiEntity, GuiEntityError, LightCoords,
    LivingDrawError, LivingPose, Tag, WorldDrawContext, WorldEpoch, WorldLiving,
};

/// Keeps what it is asked to draw and answers with the next of `answers`.
struct Draw<T> {
    asked: Vec<(GuiEntity, T)>,
    answers: Vec<Result<(), LivingDrawError>>,
}
impl<T> Draw<T> {
    fn ask(&mut self, entity: &GuiEntity, how: T) -> Result<(), LivingDrawError> {
        self.asked.push((entity.clone(), how));
        self.answers.remove(0)
    }
}
impl BlockEntityDrawContext for Draw<Option<LivingPose>> {
    fn draw_living(
        &mut self,
        entity: &GuiEntity,
        pose: Option<LivingPose>,
    ) -> Result<(), LivingDrawError> {
        self.ask(entity, pose)
    }
}
impl WorldDrawContext for Draw<WorldLiving> {
    fn draw_living(
        &mut self,
        entity: &GuiEntity,
        placement: &WorldLiving,
    ) -> Result<(), LivingDrawError> {
        self.ask(entity, *placement)
    }
}

fn entities() -> [GuiEntity; 4] {
    let data = Compound::from([("IsBaby".into(), Tag::Byte(1))]);
    [
        GuiEntity::with_data("minecraft:zombie", data),
        GuiEntity::kind("wire_test:golem"),
        GuiEntity::existing(EntityRef::new(WorldEpoch::new(3), 42)),
        GuiEntity::existing(EntityRef::new(WorldEpoch::new(3), 0)),
    ]
}
fn answers() -> Vec<Result<(), LivingDrawError>> {
    vec![
        Ok(()),
        Err(LivingDrawError::BadPose),
        Err(LivingDrawError::CapacityExceeded),
        Err(LivingDrawError::Entity(GuiEntityError::NoEntity)),
    ]
}
fn pose() -> LivingPose {
    LivingPose::facing(37.5)
        .looking(-12.0, 8.25)
        .walking(3.5, 0.75)
        .aged(120.5)
}

/// Serves the guest's calls against `frame` while `calls` runs.
fn serving(frame: boundary::Frame, calls: impl FnOnce()) {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut cx = Box::new(boundary::Cx::default());
    cx.frames.push(frame);
    let pointer = &mut *cx as *mut boundary::Cx;
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: cx and its frame's draw remain live for this synchronous transport.
        unsafe { boundary::serve(id, pointer, bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    calls();
    guest::set_transport(None);
}

#[test]
fn a_wasm_mods_posed_mob_crosses_in_a_block_entitys_draw() {
    let mut draw = Draw {
        asked: Vec::new(),
        answers: answers(),
    };
    let poses = [Some(pose()), None, Some(LivingPose::default()), None];
    let mut frame = boundary::Frame::default();
    frame.set_block_entity_draw_context_mut(&mut draw);
    serving(frame, || {
        for ((entity, pose), answer) in entities().iter().zip(poses).zip(answers()) {
            assert_eq!(
                BlockEntityDrawContext::draw_living(&mut guest::Guest, entity, pose),
                answer
            );
        }
    });
    let sent: Vec<_> = entities().into_iter().zip(poses).collect();
    assert_eq!(draw.asked, sent);
}

#[test]
fn a_wasm_mods_posed_mob_crosses_in_the_worlds_draw() {
    let mut draw = Draw {
        asked: Vec::new(),
        answers: answers(),
    };
    let at = WorldLiving::new([1.5, -64.0, 3.0e7]);
    let light = LightCoords::new(7, 15).unwrap();
    let placements = [at, at.posed(pose()), at.scaled(0.25), at.lit(light)];
    let mut frame = boundary::Frame::default();
    frame.set_world_draw_context_mut(&mut draw);
    serving(frame, || {
        for ((entity, placement), answer) in entities().iter().zip(&placements).zip(answers()) {
            assert_eq!(
                WorldDrawContext::draw_living(&mut guest::Guest, entity, placement),
                answer
            );
        }
    });
    let sent: Vec<_> = entities().into_iter().zip(placements).collect();
    assert_eq!(draw.asked, sent);
}
