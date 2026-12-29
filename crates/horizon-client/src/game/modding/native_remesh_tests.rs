//! Both a native caller and a Wasm client tick borrow the game's live client level.
use super::native_entity_refs::tests::{run_on_guest_stack, with_client_game};
use horizon_client::chunk::Chunk;
use horizon_mod_wasm::fixture;
use mod_api::__private::{ModPhase, PhaseOwner};
use mod_api::{ClientHost, Hooks, LevelWriteError, wire::Writer};
use std::sync::Arc;

/// The guest marks a separate section only after checking both replies. The runtime
/// catches guest traps, so even a bad count after a successful write must be observable.
fn overlay_guest() -> horizon_mod_wasm::WasmMod {
    let calls = [
        ("ClientHost", "remesh_section"),
        ("ClientHost", "remesh_sections"),
    ];
    let mut section = Writer::new();
    section.put(&[-1i32, 4, 0]);
    section.put(&true);
    let mut bounds = Writer::new();
    bounds.put(&[-1i32, 95, 0]);
    bounds.put(&[0i32, 96, 0]);
    let mut verified = Writer::new();
    verified.put(&[3i32, 0, 0]);
    verified.put(&false);
    let data = |w: &Writer| {
        w.bytes()
            .iter()
            .map(|b| format!("\\{b:02x}"))
            .collect::<String>()
    };
    let check = |count| {
        let mut expected = Writer::new();
        expected.put(&Ok::<u64, LevelWriteError>(count));
        let bytes = expected.bytes();
        let mut code = format!("i32.const {} i32.ne if unreachable end ", bytes.len());
        for (i, b) in bytes.iter().enumerate() {
            use std::fmt::Write;
            write!(
                code,
                "i32.const {} i32.load8_u i32.const {b} i32.ne if unreachable end ",
                8192 + i
            )
            .unwrap();
        }
        code
    };
    let bytes = wat::parse_str(fixture::by_name(
        &format!(
            r#"(module
                (@custom "dylink.0" "\01\04\00\00\00\00")
                (import "env" "memory" (memory 1))
                (import "env" "__indirect_function_table" (table 1 funcref))
                (import "horizon" "host" (func $host (param i32 i32 i32 i32 i32) (result i32)))
                (func (export "horizon_layout") (result i64) i64.const {layout})
                (func (export "horizon_in") (param i32) (result i32) i32.const 512)
                (data (i32.const 4096) "{section}")
                (data (i32.const 4352) "{bounds}")
                (data (i32.const 4608) "{verified}")
                (func (export "horizon_hook") (param i32) (result i64)
                    i32.const {one} i32.const 4096 i32.const {one_len} i32.const 8192 i32.const 256 call $host
                    {check_section}
                    i32.const {many} i32.const 4352 i32.const {many_len} i32.const 8192 i32.const 256 call $host
                    {check_box}
                    i32.const {one} i32.const 4608 i32.const {verified_len} i32.const 8192 i32.const 256 call $host drop
                    i64.const 0))"#,
            layout = *mod_api::wire::LAYOUT,
            section = data(&section),
            bounds = data(&bounds),
            verified = data(&verified),
            one = fixture::import_id(calls[0].0, calls[0].1).unwrap(),
            many = fixture::import_id(calls[1].0, calls[1].1).unwrap(),
            one_len = section.bytes().len(),
            many_len = bounds.bytes().len(),
            verified_len = verified.bytes().len(),
            check_section = check(6),
            check_box = check(2),
        ),
        &calls,
    ))
    .unwrap();
    fixture::module(&bytes).unwrap()
}

#[test]
fn remesh_on_a_partial_client_host_is_unavailable() {
    let host: &mut dyn ClientHost = &mut super::client_reload::StartupClientHost;
    let unavailable = Err(LevelWriteError::Unavailable);
    assert_eq!(host.remesh_section([0; 3], true), unavailable);
    assert_eq!(host.remesh_sections([0; 3], [15; 3]), unavailable);
}

#[test]
#[ignore = "daily"]
fn native_and_wasm_remesh_only_the_joined_client_level() {
    run_on_guest_stack(|| with_client_game(check_client_level));
}

fn check_client_level(game: &mut super::Game<'_>) {
    let _phase = PhaseOwner::scope(ModPhase::World);
    let unavailable = Err(LevelWriteError::Unavailable);
    let host: &mut dyn ClientHost = game;
    assert_eq!(host.remesh_section([0; 3], true), unavailable);

    game.title = None;
    let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(pipe, "Steve").unwrap();
    for x in [-1, 0, 3] {
        game.world
            .chunks
            .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    let host: &mut dyn ClientHost = game;
    assert_eq!(host.remesh_sections([0; 3], [15; 3]), unavailable);
    game.remote.as_mut().unwrap().logged_in = true;
    {
        let _reload = PhaseOwner::scope(ModPhase::Reloading);
        let host: &mut dyn ClientHost = game;
        assert_eq!(host.remesh_section([0; 3], false), unavailable);
        assert_eq!(host.remesh_sections([0; 3], [15; 3]), unavailable);
    }
    assert!(game.world.dirty_sections.is_empty());
    let host: &mut dyn ClientHost = game;
    assert_eq!(host.remesh_section([3, -1, 0], false), Ok(1));
    assert_eq!(host.remesh_sections([48, -1, 0], [63, -1, 0]), Ok(0));
    assert_eq!(host.remesh_section([2, -1, 0], true), Ok(0));

    overlay_guest().client_tick_post(game, &mut mod_api::ClientTickPostEvent {});
    for x in [-1, 0] {
        for sy in 7..=10 {
            assert!(game.world.dirty_sections.contains(&(x, sy, 0)));
        }
    }
    assert!(game.world.dirty_sections.contains(&(3, 3, 0)));
    assert!(
        game.world.dirty_sections.contains(&(3, 4, 0)),
        "guest checked both counts"
    );
    assert_eq!(game.world.dirty_sections.len(), 10);
    assert_eq!(game.world.chunks.len(), 3);

    game.remote.as_mut().unwrap().reconfiguring = Some(1);
    let host: &mut dyn ClientHost = game;
    assert_eq!(host.remesh_section([0; 3], false), unavailable);
    assert_eq!(game.world.dirty_sections.len(), 10);
}
