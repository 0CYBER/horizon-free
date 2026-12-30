//! A guest asks through the client host, without a separate render-assets frame.
use super::*;
use mod_api::{
    BakedModelAlternative, BakedModelKey, BlockState, BlockStateRecord, ClientHost, ModelError,
    RenderAssets,
};

struct Client(BlockState);
impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client);
impl ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(services));
impl mod_api::prelude::ServicesClientHost for Client {
    fn render_assets(&self) -> &dyn RenderAssets {
        self
    }
}
impl RenderAssets for Client {
    fn block_state_model_keys(
        &self,
        state: BlockState,
    ) -> Result<Vec<BakedModelAlternative>, ModelError> {
        if state != self.0 {
            return Err(ModelError::UnknownModel);
        }
        Ok(vec![
            BakedModelAlternative::new("test:block/post".into(), [0; 3], false, 0, 1),
            BakedModelAlternative::new("test:block/arm".into(), [3, 1, 2], true, 1, 7),
            BakedModelAlternative::new("test:block/arm".into(), [3, 1, 2], true, 1, 4),
        ])
    }
}

#[test]
fn a_guest_gets_only_the_requested_states_ordered_model_keys() {
    mod_api::__private::initialize().unwrap();
    let mods: mod_api::Mods = vec![].into();
    mod_api::testing::with_mods(mods.clone(), || {
        mod_api::__private::part_tests::install_parts_fixture(&mods).unwrap();
        let properties = ["false", "true"].map(|value| {
            std::collections::BTreeMap::from([("powered".to_owned(), value.to_owned())])
        });
        mod_api::__private::resolve_block_keys(["test:panel"], |_| {
            horizon_mod_runtime::block_definitions::BlockDefinition::new(&properties.each_ref(), 0)
                .map_err(|e| format!("{e:?}"))
        })
        .unwrap();
        let key = mod_api::__private::block_key("test:panel").unwrap();
        let state = BlockStateRecord::new(key, 1).into();
        let client = Client(state);
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
        let mut frame = boundary::Frame::default();
        frame.set_client_host(&client);
        let mut cx = boundary::Cx::default();
        cx.frames.push(frame);
        let cx = std::cell::RefCell::new(cx);
        guest::set_transport(Some(Rc::new(move |id, bytes| {
            let mut out = Writer::new();
            // SAFETY: the client outlives the synchronous transport.
            unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
            out.into_bytes()
        })));
        let host: &dyn ClientHost = &guest::Guest;
        let assets = host.render_assets();
        let answers = assets.block_state_model_keys(state).unwrap();
        let refused = assets.block_state_model_keys(BlockStateRecord::new(key, u16::MAX).into());
        guest::set_transport(None);
        let arm = BakedModelKey::Variant {
            model: "test:block/arm",
            rotations: [3, 1, 2],
            uv_lock: true,
        };
        assert_eq!(
            answers
                .iter()
                .map(|choice| (choice.key(), choice.part, choice.weight))
                .collect::<Vec<_>>(),
            [
                (
                    BakedModelKey::Variant {
                        model: "test:block/post",
                        rotations: [0; 3],
                        uv_lock: false,
                    },
                    0,
                    1,
                ),
                (arm, 1, 7),
                (arm, 1, 4),
            ]
        );
        assert_eq!(refused, Err(ModelError::UnknownModel));
    });
}
