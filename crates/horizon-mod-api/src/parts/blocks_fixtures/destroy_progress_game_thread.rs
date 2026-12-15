/// Install parts that answer a dig's progress: a lit furnace breaks in one tick and an unlit
/// one is left to vanilla (an answer that depends on the state's properties), stone gets a
/// negative answer, which counts as never breaking, bedrock (hardness -1, unbreakable in
/// vanilla) breaks at once, and dirt digs at half vanilla's speed, scaling the answer the
/// part is told (a Java override's `super.getDestroyProgress(...) * 0.5`).
pub fn destroy_progress_game_thread() {
    struct LitBreaksAtOnce;
    #[mod_api::horizon_part]
    impl BlockPart for LitBreaksAtOnce {
        fn destroy_progress(
            &self,
            host: HostSide<'_>,
            event: &mut DestroyProgressEvent,
        ) -> Option<f32> {
            let metadata = match &host {
                HostSide::Server(host) => host.block_states(),
                HostSide::Client(host) => host.block_states(),
            };
            (event.state.property(&metadata, "lit") == Ok(Some("true"))).then_some(1.0)
        }
    }
    struct Negative;
    #[mod_api::horizon_part]
    impl BlockPart for Negative {
        fn destroy_progress(&self, _: HostSide<'_>, _: &mut DestroyProgressEvent) -> Option<f32> {
            Some(-2.0)
        }
    }
    struct HalfSpeed;
    #[mod_api::horizon_part]
    impl BlockPart for HalfSpeed {
        fn destroy_progress(&self, _: HostSide<'_>, event: &mut DestroyProgressEvent) -> Option<f32> {
            Some(event.vanilla * 0.5)
        }
    }
    struct BreaksAtOnce;
    #[mod_api::horizon_part]
    impl BlockPart for BreaksAtOnce {
        fn destroy_progress(&self, _: HostSide<'_>, _: &mut DestroyProgressEvent) -> Option<f32> {
            Some(1.0)
        }
    }
    struct ProgressMod;
    #[mod_api::__subscriptions]
    impl Hooks for ProgressMod {
        fn register(&self, r: &mut dyn Registrar, _: &crate::RegistrationContext) {
            let furnace = r.block_key("minecraft:furnace");
            r.block_part(furnace, LitBreaksAtOnce);
            let stone = r.block_key("minecraft:stone");
            r.block_part(stone, Negative);
            let dirt = r.block_key("minecraft:dirt");
            r.block_part(dirt, HalfSpeed);
            let bedrock = r.block_key("minecraft:bedrock");
            r.block_part(bedrock, BreaksAtOnce);
        }
    }
    let mods: crate::Mods = vec![ModEntry::new("progress_test", Box::new(ProgressMod))].into();
    crate::__private::install(mods.clone());
    install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false).unwrap();
    mark_game_thread();
}
