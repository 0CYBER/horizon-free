#[test]
fn delivers_dropped_paths_in_order_to_all_listeners() {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    struct Listener(Arc<Mutex<Vec<Vec<PathBuf>>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn screen_files_dropped(
            &self,
            _: &dyn ClientHost,
            event: &mut ScreenFilesDroppedEvent<'_>,
        ) {
            self.0.lock().unwrap().push(event.paths.to_vec());
        }
    }

    let first = Arc::new(Mutex::new(Vec::new()));
    let second = Arc::new(Mutex::new(Vec::new()));
    let mods: Vec<ModEntry> = vec![
        ModEntry::new("first", Box::new(Listener(Arc::clone(&first)))),
        ModEntry::new("second", Box::new(Listener(Arc::clone(&second)))),
    ];
    install(mods.into());

    let view = ScreenView(&());
    #[cfg(unix)]
    let second_path = {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(b"/tmp/a\xff.png".to_vec()))
    };
    #[cfg(not(unix))]
    let second_path = PathBuf::from("second.png");
    let expected = vec![PathBuf::from("/tmp/first.zip"), second_path];

    dispatch_screen_files_dropped(&TestHost, &view, &expected);

    assert_eq!(*first.lock().unwrap(), vec![expected.clone()]);
    assert_eq!(*second.lock().unwrap(), vec![expected]);
}
