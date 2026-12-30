use super::*;
use mod_api::{
    ControlPresentation, DrawContext, ScreenControl, ScreenControlKind, Text, WidgetFace,
    WidgetState,
};

pub(super) struct ScreenControlsHooks;
impl ScreenControlsHooks {
    pub(super) fn screen_controls(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenControlsEvent<'_>,
    ) {
        if event.screen.id != "mod" {
            return;
        }
        for control in event.controls {
            if let ScreenControlKind::Slider { value, track } = control.kind
                && value == 0.75
                && track == [14.0, 100.0]
                && control.focused
            {
                let mut style = ControlPresentation::new(control.id);
                style.outline = Some(0xff00_ff00);
                event.presentation.push(style);
            }
        }
    }
}

#[test]
fn a_wasm_screen_listener_decorates_only_the_matching_slider() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    struct Client;
    impl mod_api::Host for Client {}
    mod_api::impl_host_areas!(Client);
    impl mod_api::ClientHost for Client {}
    mod_api::impl_client_host_areas!(Client);
    install_counter();
    let screen = mod_api::ScreenView::from(mod_api::__private::built::ScreenView {
        id: "mod",
        menu: None,
        title: None,
        rect: [0.0, 0.0, 320.0, 240.0],
        slots: 0,
        mouse: [0.0; 2],
        partial_tick: 0.0,
    });
    let mut slider = ScreenControl::new(
        u64::MAX - 2,
        "pitch".into(),
        ScreenControlKind::Slider {
            value: 0.75,
            track: [14.0, 100.0],
        },
        [10.0, 30.0, 108.0, 20.0],
    );
    slider.focused = true;
    let button = ScreenControl::new(
        1,
        "apply".into(),
        ScreenControlKind::Button,
        [10.0, 60.0, 108.0, 20.0],
    );
    let mut presentation = Vec::new();
    WasmMod::default().screen_controls(
        &Client,
        &mut mod_api::ScreenControlsEvent {
            screen: &screen,
            controls: &[button, slider],
            presentation: &mut presentation,
        },
    );
    assert_eq!(presentation.len(), 1);
    assert_eq!(presentation[0].id, u64::MAX - 2);
    assert_eq!(presentation[0].outline, Some(0xff00_ff00));
}

#[test]
fn a_wasm_cycle_keeps_its_label_and_next_narration_distinct() {
    #[derive(Default)]
    struct Draw(Option<(Text, Option<Text>, WidgetFace, WidgetState)>);
    impl DrawContext for Draw {
        fn widget_control(
            &mut self,
            _: [f32; 4],
            label: &Text,
            next: Option<&Text>,
            face: WidgetFace,
            state: WidgetState,
        ) -> Result<(), mod_api::TextFormError> {
            self.0 = Some((label.clone(), next.cloned(), face, state));
            Ok(())
        }
    }
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut draw = Draw::default();
    let mut frame = boundary::Frame::default();
    frame.set_draw_context_mut(&mut draw);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: draw and its frame are live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let current = Text::literal("off");
    let next = Text::literal("on");
    let mut state = WidgetState::new(9);
    state.focused = true;
    guest::Guest
        .widget_control(
            [4.0, 8.0, 40.0, 20.0],
            &current,
            Some(&next),
            WidgetFace::Cycle { index: 1, count: 2 },
            state,
        )
        .unwrap();
    guest::set_transport(None);
    assert_eq!(
        draw.0,
        Some((
            current,
            Some(next),
            WidgetFace::Cycle { index: 1, count: 2 },
            state
        ))
    );
}
