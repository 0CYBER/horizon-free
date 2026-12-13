use super::*;
use mod_api::DrawContext;

/// The game's side: records each scaled line it is asked for.
#[derive(Default)]
struct Draw {
    lines: Vec<(String, [f32; 2], u32, bool, f32)>,
}
impl DrawContext for Draw {
    fn text_scaled(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool, scale: f32) {
        self.lines.push((text.to_owned(), at, argb, shadow, scale));
    }
}

#[test]
fn wire_loopback_a_guests_scaled_text_reaches_the_draw_context_with_its_scale() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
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
    guest::Guest.text_scaled("FPS: 60", [10.0, 20.0], 0xFFFF_FFFF, true, 1.5);
    guest::Guest.text_scaled("small", [1.0, 2.0], 0xFF11_2233, false, 0.5);
    guest::set_transport(None);
    drop(cx);
    assert_eq!(
        draw.lines,
        [
            ("FPS: 60".to_owned(), [10.0, 20.0], 0xFFFF_FFFF, true, 1.5),
            ("small".to_owned(), [1.0, 2.0], 0xFF11_2233, false, 0.5),
        ]
    );
}
