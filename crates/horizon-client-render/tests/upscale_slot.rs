use horizon_client_render::render_slots::upscale::{self, NativeUpscale};

#[test]
fn upscale_slot_is_optional_and_installed_once() {
    assert!(!upscale::is_installed());

    fn first_listener(frame: &mut NativeUpscale<'_>) {
        frame.mark_handled();
        frame.skip_sharpen();
    }

    upscale::install(|| Some(first_listener));
    assert!(upscale::is_installed());

    // Second installation is ignored; returning None here proves the first selector remains active.
    upscale::install(|| None);
    assert!(upscale::is_installed());
}
