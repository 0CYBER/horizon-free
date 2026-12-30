mod stubs {
    #[derive(Clone, Debug, PartialEq)]
    pub(super) struct ScreenControl(pub u64);
    #[derive(Clone, Debug, PartialEq)]
    pub(super) struct ControlPresentation(pub u64, pub u32);
}

#[test]
fn controls_collect_decorations_in_listener_order_without_changing_the_snapshot() {
    struct Decorate(u32);
    #[mod_api::__subscriptions]
    impl Hooks for Decorate {
        fn screen_controls(&self, _: &dyn ClientHost, event: &mut ScreenControlsEvent<'_>) {
            let controls: &[ScreenControl] = event.controls;
            event
                .presentation
                .push(ControlPresentation(controls[1].0, self.0));
        }
    }
    let mods = vec![
        ModEntry::new("first", Box::new(Decorate(12))),
        ModEntry::new("second", Box::new(Decorate(27))),
    ];
    install(mods.into());
    let controls = [ScreenControl(7), ScreenControl(u64::MAX)];
    let mut changes = Vec::new();
    dispatch_screen_controls(&TestHost, &ScreenView(&()), &controls, &mut changes);
    assert_eq!(
        changes,
        [
            ControlPresentation(u64::MAX, 12),
            ControlPresentation(u64::MAX, 27)
        ]
    );
}
