use super::*;

struct Finish;
#[mod_api::horizon_part]
impl mod_api::BlockPart for Finish {
    fn add_hit_effects(
        &self,
        _: &mut dyn mod_api::ClientHost,
        event: &mut mod_api::AddHitEffectsEvent<'_>,
    ) {
        if event.face == mod_api::Direction::East {
            let (sprite, tint) = event.material.as_mut().unwrap();
            *sprite = format!("fixture:{sprite}");
            *tint ^= 0xffffff;
        }
    }

    fn add_destroy_effects(
        &self,
        _: &mut dyn mod_api::ClientHost,
        event: &mut mod_api::AddDestroyEffectsEvent<'_>,
    ) {
        if event.pos.y == 63 {
            *event.material = None;
        }
    }
}

#[test]
fn wire_loopback_block_debris_replaces_and_clears_the_material() {
    struct Client;
    impl mod_api::Host for Client {}
    mod_api::impl_host_areas!(Client);
    impl mod_api::ClientHost for Client {}
    mod_api::impl_client_host_areas!(Client);
    install_counter();
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let index = guest::add_handler(vec![guest::view::<dyn mod_api::BlockPart>(Arc::new(
        Finish,
    ))]);
    let proxy = WasmHandler {
        index,
        module: WasmMod {
            group: 0,
            subscribed: &[],
            listeners: &[],
            corrupt: false,
        },
    };
    let state = mod_api::BlockStateRecord::new(REGISTERED_BLOCK.get().unwrap(), 0);
    let pos = mod_api::BlockPos::new(5, 63, 4);
    let mut material = Some(("block/stone".into(), 0x112233));
    mod_api::BlockPart::add_hit_effects(
        &proxy,
        &mut Client,
        &mut mod_api::AddHitEffectsEvent {
            state: state.into(),
            pos,
            face: mod_api::Direction::East,
            material: &mut material,
        },
    );
    assert_eq!(material, Some(("fixture:block/stone".into(), 0xeeddcc)));
    mod_api::BlockPart::add_destroy_effects(
        &proxy,
        &mut Client,
        &mut mod_api::AddDestroyEffectsEvent {
            state: state.into(),
            pos,
            material: &mut material,
        },
    );
    assert_eq!(material, None);
}
