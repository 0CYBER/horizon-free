use super::*;
use mod_api::{CursorShape, DrawContext};

/// The game's side: records each shape it is asked for.
#[derive(Default)]
struct Draw(Vec<CursorShape>);
impl DrawContext for Draw {
    fn request_cursor(&mut self, shape: CursorShape) {
        self.0.push(shape);
    }
}

#[test]
fn wire_loopback_a_guests_cursor_requests_reach_the_draw_context_in_order() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let shapes = [
        CursorShape::Arrow,
        CursorShape::Ibeam,
        CursorShape::Crosshair,
        CursorShape::PointingHand,
        CursorShape::ResizeNs,
        CursorShape::ResizeEw,
        CursorShape::ResizeAll,
        CursorShape::NotAllowed,
    ];
    let mut draw = Draw::default();
    let mut cx = Box::new(boundary::Cx::default());
    let mut frame = boundary::Frame::default();
    frame.set_draw_context_mut(&mut draw);
    cx.frames.push(frame);
    let pointer = &mut *cx as *mut boundary::Cx;
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: the context and its frame outlive this synchronous transport.
        unsafe { boundary::serve(id, pointer, bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    for shape in shapes {
        guest::Guest.request_cursor(shape);
    }
    guest::set_transport(None);
    drop(cx);
    assert_eq!(draw.0, shapes);
}
