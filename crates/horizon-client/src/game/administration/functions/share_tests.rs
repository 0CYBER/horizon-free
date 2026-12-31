//! Sharing immutable function definitions: a plain function run borrows its
//! lines from the store instead of deep-cloning the whole `Function` and every
//! line `String` per call. Macro functions keep their substitution path.
use super::*;
use horizon_client::datapack::FunctionLine;

fn score(game: &Game<'_>, holder: &str) -> Option<i32> {
    game.score.board.score(holder, "t").map(|s| s.value)
}

/// The guard is a differential, so it needs no calibrated absolute bound: the
/// per-call entry `run_function_by_id` minus the same lines executed directly
/// via `execute_line` under the same permission and source cancels the shared
/// parse+execute cost and leaves only the call machinery — 2 allocations on
/// this head (the `exec.functions.push` buffer and id-string clone), 69 on the
/// base (store clone 34 + instantiate 33 + push 2). Reintroducing either clone
/// half adds >= 33 and trips the bound. The protocol was validated on both
/// arms with a matched probe harness (see the PR proof); like every game test
/// here it needs HORIZON_TEST_RESOURCES, so it runs in the daily set
/// (tools/ci/ignored-tests/daily-horizon-client-functions.txt). The allocation
/// assertions are gated to the builds where the counting allocator is the
/// game's global one, as lending_tests and dragon_query do; under the other
/// allocator features the same calls run unmeasured for the behavior checks.
#[test]
#[ignore = "daily"]
fn a_plain_function_run_clones_no_function_or_line_strings() {
    const LINES: usize = 32;
    const LINE: &str = "scoreboard players add #n t 1";
    let mut resources = None;
    let mut game = crate::game::native_machines::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.fns.loaded = true;
    game.exec = ExecState::default();
    let source = game.player_source();
    let _ = game.execute_line("scoreboard objectives add t dummy", source);
    let line_strs: Vec<String> = (0..LINES).map(|_| LINE.to_owned()).collect();
    game.fns.store.functions.insert(
        "t:probe".into(),
        Arc::new(Function {
            id: "t:probe".into(),
            lines: line_strs
                .iter()
                .map(|l| FunctionLine::Command(l.clone()))
                .collect(),
            parameters: Vec::new(),
        }),
    );
    let entry_source = game.server_source();
    let inner = Source {
        silent: true,
        store: None,
        ..game.server_source()
    };
    // Warm both paths once so any lazy initialization is paid symmetrically.
    game.exec = ExecState::default();
    game.run_function_by_id("t:probe", None, entry_source);
    game.exec = ExecState::default();
    let level = std::mem::replace(&mut game.ui.registries.permission, game.fns.command_level());
    for line in &line_strs {
        let _ = game.execute_line(line, inner);
    }
    game.ui.registries.permission = level;
    assert_eq!(score(&game, "#n"), Some(2 * LINES as i32));
    // The allocation assertions hold only where the counting allocator is the
    // game's global one; the other allocator features replace it (the same gate
    // lending_tests and dragon_query use), and there the calls still run below
    // for the behavior assertions.
    #[cfg(not(any(
        feature = "system-allocator",
        feature = "alloc-count",
        feature = "alloc-census",
        feature = "heap-owner"
    )))]
    {
        // Control: the counter must observe a known allocation.
        let (_, control) =
            horizon_threads::allocation_count::measure(|| std::hint::black_box(vec![0u8; 128]));
        assert!(
            control > 0,
            "allocation counter did not observe its control"
        );
        // Measured call through the per-tick entry.
        game.exec = ExecState::default();
        let (_, a) = horizon_threads::allocation_count::measure(|| {
            game.run_function_by_id("t:probe", None, entry_source)
        });
        // Measured lookup through the shared entry: the Arc clone allocates
        // nothing, so only the result Vec remains (35 allocations on the base).
        // The result leaves the closure and is asserted outside so an
        // optimized build cannot elide the allocation.
        let (found, lookup) =
            horizon_threads::allocation_count::measure(|| game.functions_named("t:probe"));
        assert_eq!(found.unwrap().len(), 1);
        assert_eq!(
            lookup, 1,
            "functions_named must clone only the Arc plus the one result Vec: {lookup} allocations"
        );
        // Measured differential: the entry call minus the same lines run directly.
        game.exec = ExecState::default();
        let level = std::mem::replace(&mut game.ui.registries.permission, game.fns.command_level());
        let (_, b) = horizon_threads::allocation_count::measure(|| {
            for line in &line_strs {
                let _ = game.execute_line(line, inner);
            }
        });
        game.ui.registries.permission = level;
        let diff = a as isize - b as isize;
        println!("share_tests: entry={a} direct_lines={b} lookup={lookup} diff={diff}");
        assert!(
            diff <= 4,
            "the per-call entry must not deep-clone the function or its lines: entry {a} vs direct lines {b} (diff {diff})"
        );
    }
    #[cfg(any(
        feature = "system-allocator",
        feature = "alloc-count",
        feature = "alloc-census",
        feature = "heap-owner"
    ))]
    {
        // The same calls without the counter, which is not the global
        // allocator in this build.
        game.exec = ExecState::default();
        game.run_function_by_id("t:probe", None, entry_source);
        let _ = game.functions_named("t:probe");
        game.exec = ExecState::default();
        let level = std::mem::replace(&mut game.ui.registries.permission, game.fns.command_level());
        for line in &line_strs {
            let _ = game.execute_line(line, inner);
        }
        game.ui.registries.permission = level;
    }
    assert_eq!(score(&game, "#n"), Some(4 * LINES as i32));
}
