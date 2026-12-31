use super::*;

struct Answer(Option<usize>);
impl mod_api::SkinProcessor for Answer {
    fn process(&self, _: u32, _: u32, _: &[u8]) -> Option<Vec<u8>> {
        self.0.map(|len| vec![7u8; len])
    }
}
struct Panics(Arc<AtomicUsize>);
impl mod_api::SkinProcessor for Panics {
    fn process(&self, _: u32, _: u32, _: &[u8]) -> Option<Vec<u8>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        panic!("a broken processor")
    }
}
fn processor(p: impl mod_api::SkinProcessor) -> Processor {
    Processor {
        processor: Arc::new(p),
        failed: Default::default(),
    }
}

/// The download worker that asks a processor can enter a wasm guest.
#[test]
fn a_processor_is_asked_on_a_guest_sized_stack() {
    struct Stack;
    impl mod_api::SkinProcessor for Stack {
        fn process(&self, _: u32, _: u32, _: &[u8]) -> Option<Vec<u8>> {
            horizon_guest_stack::check_current()
                .is_ok()
                .then(|| vec![9u8; 64 * 64 * 4])
        }
    }
    register_skin_processors(vec![Arc::new(Stack)]);
    let root = std::env::temp_dir().join(format!("horizon-skin-stack-{}", std::process::id()));
    let mut d = Downloader::new(root.clone());
    d.fetch = |_| {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 128, 128);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255; 128 * 128 * 4])
            .unwrap();
        Some(png)
    };
    let url = "https://textures.minecraft.net/texture/hd";
    for _ in 0..500 {
        if d.state(Kind::Skin, url) != Download::Pending {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(d.state(Kind::Skin, url), Download::Ready);
    std::fs::remove_dir_all(root).ok();
}

/// A refused skin goes to the processors in order: an answer of another length is ignored, one
/// that panics is asked no more, and the first 64×64 answer is the skin.
#[test]
fn the_first_full_answer_wins_and_a_panicking_processor_is_dropped() {
    let panicked = Arc::<AtomicUsize>::default();
    let processors = [
        processor(Answer(Some(10))),
        processor(Panics(panicked.clone())),
        processor(Answer(Some(64 * 64 * 4))),
        processor(Answer(Some(64 * 64 * 4 + 4))),
    ];
    let hd = vec![0u8; 128 * 128 * 4];
    let image = processed(&processors, 128, 128, &hd).unwrap();
    assert_eq!(image.len(), 64 * 64 * 4);
    assert_eq!(panicked.load(Ordering::Relaxed), 1);
    assert!(processed(&processors[..2], 128, 128, &hd).is_none());
    // the second skin was not offered to the one that panicked
    assert_eq!(panicked.load(Ordering::Relaxed), 1);
    // a vanilla-sized skin never reaches them
    assert!(process_skin(64, 64, &vec![0u8; 64 * 64 * 4]).is_some());
}

#[test]
fn oversized_skin_and_cape_headers_are_rejected_before_decoding() {
    let huge = crate::hud::claimed_size_png(16_384, 16_384);
    assert!(!png_shape_allowed(&huge, true));
    assert!(!png_shape_allowed(&huge, false));
    assert!(decode_checked(&huge, true).is_err());
    assert!(decode_checked(&huge, false).is_err());
    assert!(!png_shape_allowed(
        &crate::hud::claimed_size_png(65, 64),
        true
    ));
    assert!(!png_shape_allowed(
        &crate::hud::claimed_size_png(MAX_SKIN_IMAGE_SIDE + 1, 64),
        false
    ));
    assert!(png_shape_allowed(
        &crate::hud::claimed_size_png(64, 32),
        true
    ));
    assert!(png_shape_allowed(
        &crate::hud::claimed_size_png(64, 64),
        true
    ));
    assert!(png_shape_allowed(
        &crate::hud::claimed_size_png(22, 17),
        false
    ));
    assert!(png_shape_allowed(
        &crate::hud::claimed_size_png(MAX_SKIN_IMAGE_SIDE, MAX_SKIN_IMAGE_SIDE),
        false
    ));
    let root = std::env::temp_dir().join(format!("horizon-oversized-skin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let file = root.join("huge.png");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(&file, &huge).unwrap();
    assert!(read_offline_skin(&file, "classic").is_err());
    assert!(
        Downloader::load_texture(
            &root,
            Kind::Cape,
            "abcdef",
            "https://example/cape.png",
            |_| Some(huge.clone()),
        )
        .is_none()
    );
    let _ = std::fs::remove_dir_all(&root);
}
