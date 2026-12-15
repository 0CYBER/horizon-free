use super::*;
use mod_api::client::hud_layout::{GuiDraw, PoseOp};
use mod_api::{DrawContext, GuiVertex};

/// The game's side: records each triangle batch and each painted buffer it is asked for.
#[derive(Default)]
struct Draw {
    triangles: Vec<Vec<[GuiVertex; 3]>>,
    painted: Vec<Vec<GuiDraw>>,
}
impl DrawContext for Draw {
    fn triangles(&mut self, triangles: &[[GuiVertex; 3]]) {
        self.triangles.push(triangles.to_vec());
    }
    fn gui_paint(&mut self, draws: &[GuiDraw]) -> Result<(), mod_api::text::TextFormError> {
        self.painted.push(draws.to_vec());
        Ok(())
    }
}

fn sample_triangles() -> Vec<[GuiVertex; 3]> {
    vec![[
        GuiVertex {
            pos: [1.5, 2.5],
            argb: 0x80FF_0000,
        },
        GuiVertex {
            pos: [10.0, 2.5],
            argb: 0xFF00_FF00,
        },
        GuiVertex {
            pos: [5.0, 12.0],
            argb: 0x4000_00FF,
        },
    ]]
}

#[test]
fn a_triangles_op_round_trips_on_the_wire_field_for_field() {
    let draws = vec![
        GuiDraw::Push(vec![PoseOp::Translate(1.5, 2.0)]),
        GuiDraw::Triangles(sample_triangles()),
        GuiDraw::Pop,
    ];
    let mut out = Writer::new();
    out.put(&draws);
    assert_eq!(Reader::decode::<Vec<GuiDraw>>(out.bytes()).unwrap(), draws);
}

#[test]
fn wire_loopback_a_guests_triangles_reach_the_draw_context_with_their_vertices() {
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
    let tris = sample_triangles();
    guest::Guest.triangles(&tris);
    assert_eq!(
        guest::Guest.gui_paint(&[GuiDraw::Triangles(tris.clone())]),
        Ok(())
    );
    guest::set_transport(None);
    drop(cx);
    assert_eq!(draw.triangles, [tris.clone()]);
    assert_eq!(draw.painted, [vec![GuiDraw::Triangles(tris)]]);
}
