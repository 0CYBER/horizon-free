use super::*;
use mod_api::{BlockCapabilityDiscovery, Direction, LevelHost};

struct Bottom;
impl LevelHost for Bottom {
    fn min_y(&self) -> i32 {
        -64
    }
}

struct BottomPort;
impl BlockCapabilityDiscovery for BottomPort {
    fn offers(
        &self,
        level: &dyn LevelHost,
        pos: [i32; 3],
        side: Option<Direction>,
        _: mod_api::BlockState,
        _: Option<mod_api::BlockEntityRef>,
    ) -> bool {
        pos[1] == level.min_y() && side == Some(Direction::Up)
    }
}

#[test]
fn wire_loopback_block_capability_discovery_reads_the_level_and_side() {
    install_counter();
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut out = Writer::new();
    {
        let _scope = guest::resource_scope();
        let discovery: Arc<dyn BlockCapabilityDiscovery> = Arc::new(BottomPort);
        out.put_owned(discovery);
        assert_eq!(out.error(), None);
    }
    let module = WasmMod {
        group: 0,
        subscribed: &[],
        listeners: &[],
        corrupt: false,
    };
    let mut cx = boundary::Cx::default();
    cx.module = &module;
    let discovery: Arc<dyn BlockCapabilityDiscovery> = {
        // SAFETY: the module and context outlive this synchronous decode.
        let _scope = unsafe { boundary::resource_scope(&mut cx, true) };
        Reader::decode(out.bytes()).unwrap()
    };
    let state = mod_api::BlockStateRecord::new(REGISTERED_BLOCK.get().unwrap(), 0).into();
    let offers = |y, side| discovery.offers(&Bottom, [1, y, 3], Some(side), state, None);
    assert!(offers(-64, Direction::Up));
    assert!(!offers(-63, Direction::Up));
    assert!(!offers(-64, Direction::Down));
}
