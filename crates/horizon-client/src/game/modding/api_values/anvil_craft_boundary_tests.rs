use super::*;
struct NoHost;
impl mod_api::Host for NoHost {}
mod_api::impl_host_areas!(NoHost);
impl mod_api::ServerHost for NoHost {}
mod_api::impl_server_host_areas!(NoHost);
struct Watch(std::sync::Arc<std::sync::Mutex<Vec<(&'static str, i32)>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Watch {
    fn anvil_craft_pre(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::AnvilCraftPreEvent<'_>,
    ) -> mod_api::Flow {
        self.0.lock().unwrap().push(("pre", event.craft.xp_cost));
        mod_api::Flow::Continue
    }
    fn anvil_craft_post(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::AnvilCraftPostEvent<'_>,
    ) {
        self.0.lock().unwrap().push(("post", event.craft.xp_cost));
    }
}
#[test]
fn anvil_craft_pre_and_post_receive_the_converted_xp_cost() {
    prepare_stack_boundary_tests();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "watch",
            Box::new(Watch(seen.clone())),
        )]
        .into(),
        || {
            let craft = crate::menu::AnvilCraft {
                left: Some(EngineStack::new("minecraft:iron_sword", 1)),
                right: Some(EngineStack::new("minecraft:stick", 1)),
                output: EngineStack::new("minecraft:iron_sword", 1),
                xp_cost: 7,
            }
            .try_into_api()
            .unwrap();
            let mut cancel = false;
            mod_api::dispatch_anvil_craft_pre(
                &mut NoHost,
                9,
                "Steve",
                [1, 64, 2],
                &craft,
                &mut cancel,
            );
            assert!(!cancel);
            mod_api::dispatch_anvil_craft_post(&mut NoHost, 9, "Steve", [1, 64, 2], &craft);
        },
    );
    assert_eq!(*seen.lock().unwrap(), [("pre", 7), ("post", 7)]);
}
