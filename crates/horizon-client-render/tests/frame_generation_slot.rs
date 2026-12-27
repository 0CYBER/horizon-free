use horizon_client_render::render_slots::frame_generation::{
    self, FrameGenerationRequest, Generator, NativeFrameGeneration,
};

#[test]
fn frame_generation_slot_is_optional_and_installed_once() {
    assert!(!frame_generation::is_installed());

    fn request(ask: &mut FrameGenerationRequest<'_>) {
        ask.make(1);
    }
    fn generate(frame: &mut NativeFrameGeneration<'_>) {
        frame.mark_handled();
    }

    frame_generation::install(|| Some(Generator { request, generate }));
    assert!(frame_generation::is_installed());

    // Second installation is ignored; returning None here proves the first selector remains active.
    frame_generation::install(|| None);
    assert!(frame_generation::is_installed());
}
