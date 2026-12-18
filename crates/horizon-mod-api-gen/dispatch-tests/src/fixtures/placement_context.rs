#[test]
fn a_directional_item_answer_stops_later_placement_overrides() {
    use generated::mod_api::PlacementSource;
    struct Level;
    impl LevelHost for Level {}
    struct Orient(PlacementSource);
    impl ItemPart for Orient {
        fn item_subscribed(&self) -> &'static [Option<HookId>] {
            &[]
        }
        fn placement_context(
            &self,
            _: &dyn LevelHost,
            _: &mut PlacementContextEvent<'_>,
        ) -> Option<PlacementSource> {
            Some(self.0)
        }
    }
    install_parts(Parts {
        items: vec![
            leak(Orient(PlacementSource::Directional)),
            leak(Orient(PlacementSource::Player)),
        ],
        ..Parts::default()
    });
    let mut answer = None;
    dispatch_placement_context(
        &Level,
        LevelDimension,
        &PlacementContext {
            item: Some(ItemKey("test:frame")),
        },
        &mut answer,
    );
    assert_eq!(answer, Some(PlacementSource::Directional));
}

mod api {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PlacementSource {
        Player,
        Directional,
    }
}
