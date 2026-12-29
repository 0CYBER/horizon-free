//! Exercise the path handles through the generated guest and host codecs.
use super::*;
use mod_api::__private::game::BackendRefOf;
use mod_api::prelude::*;
use mod_api::{MobPath, MobRef, PathNode, PathQueryError};

struct World;
impl mod_api::Backend for World {}
mod_api::impl_backend_areas!(World, except(mobs));
impl MobsBackend for World {
    fn mob_find_path(
        &self,
        mob: MobRef,
        target: [i32; 3],
        reach: i32,
    ) -> Result<Option<MobPath>, PathQueryError> {
        if mob.entity().id() != 42 || reach != 2 || target != [-5, 9, 8] {
            return Err(PathQueryError::InvalidTarget);
        }
        Ok(Some(MobPath::new(
            vec![PathNode::new([2., 9., 8.]), PathNode::new([1., 9., 8.])],
            0,
            target,
            false,
        )))
    }
    fn mob_current_path(&self, mob: MobRef) -> Result<Option<MobPath>, PathQueryError> {
        match mob.entity().id() {
            42 => Ok(Some(MobPath::new(
                vec![PathNode::new([1., 9., 8.])],
                1,
                [1, 9, 8],
                true,
            ))),
            43 => Ok(None),
            _ => Err(PathQueryError::Unavailable),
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
fn mob_queries_distinguish_partial_complete_missing_and_unavailable_paths() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut frame = boundary::Frame::default();
    frame.set_host(&World);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: the immutable static world outlives every synchronous call.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let mob = |id| MobRef::new(mod_api::EntityRef::new(mod_api::WorldEpoch::new(7), id));
    let path = mob(42)
        .find_path(&guest::Guest, [-5, 9, 8], 2)
        .unwrap()
        .unwrap();
    assert_eq!(
        path.nodes,
        [PathNode::new([2., 9., 8.]), PathNode::new([1., 9., 8.])]
    );
    assert_eq!(
        (path.target, path.can_reach, path.next),
        ([-5, 9, 8], false, 0)
    );
    let active = mob(42).current_path(&guest::Guest).unwrap().unwrap();
    assert_eq!(active.nodes, [PathNode::new([1., 9., 8.])]);
    assert_eq!(
        (active.target, active.can_reach, active.next),
        ([1, 9, 8], true, 1)
    );
    assert_eq!(mob(43).current_path(&guest::Guest), Ok(None));
    assert_eq!(
        mob(44).current_path(&guest::Guest),
        Err(PathQueryError::Unavailable)
    );
    assert_eq!(
        mob(42).find_path(&guest::Guest, [-5, 9, 8], -1),
        Err(PathQueryError::InvalidTarget)
    );
    guest::set_transport(None);
}
