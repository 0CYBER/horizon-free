mod api {
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct FishingMedium {
        pub surface: f64,
    }
}

use mod_api::mod_api::{FishingMedium, Vec3};

#[test]
fn fishing_medium_takes_the_first_answer() {
    struct Medium(Option<f64>);
    #[mod_api::__subscriptions]
    impl Hooks for Medium {
        fn fishing_medium(
            &self,
            _: &dyn Host,
            event: &mut FishingMediumEvent<'_>,
        ) -> Option<FishingMedium> {
            assert_eq!(event.dimension, "minecraft:overworld");
            self.0.map(|surface| FishingMedium { surface })
        }
    }
    install(
        vec![
            ModEntry::new("pass", Box::new(Medium(None))),
            ModEntry::new("first", Box::new(Medium(Some(1.0)))),
            ModEntry::new("last", Box::new(Medium(Some(2.0)))),
        ]
        .into(),
    );
    let mut medium = None;
    dispatch_fishing_medium(
        &TestHost,
        calls::FishingMediumCall {
            entity: EntityRef,
            dimension: "minecraft:overworld",
            position: Vec3::default(),
            owner: None,
            medium: &mut medium,
        },
    );
    assert_eq!(medium, Some(FishingMedium { surface: 1.0 }));
}
