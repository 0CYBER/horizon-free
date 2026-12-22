use super::*;

#[test]
fn resident_ticks_have_their_own_counts_and_trees_even_at_stop() {
    use horizon_perf::view::View;
    let scratch = Scratch::new("region-workers");
    let mut perf = ServerPerf::new(0.0, 250.0);
    let feed = std::sync::Arc::new(RegionFeed::default());
    assert!(feed.begin().is_none());
    perf.start_capture(0.0, &scratch.0, options(3.0)).unwrap();
    perf.record_regions(&feed);
    let worker = || {
        let tick = feed.begin().unwrap();
        crate::spans::time("region_topology", || {});
        tick.finish(true);
    };
    std::thread::scope(|scope| {
        scope.spawn(worker).join().unwrap();
        run(&mut perf, 0, 1, 1, &[]);
        scope.spawn(worker).join().unwrap();
    });
    let saved = stop(&mut perf, 1.5, R::Normal).unwrap().unwrap();
    assert!(feed.begin().is_none());
    let capture = read(&saved.path);
    let report =
        horizon_perf::summary::summarize(&capture, "regions", &Default::default()).unwrap();
    assert!(report.contains("Region workers (2 ticks)"));
    let view = View::new(&capture);
    let main = view.resolve_thread(S::Server, None).unwrap();
    let workers = view
        .resolve_thread(S::Server, Some("Region workers"))
        .unwrap();
    assert_eq!(view.summary(S::Server, main).unwrap().count, 1);
    let summary = view.summary(S::Server, workers).unwrap();
    assert_eq!(summary.count, 2);
    if crate::spans::thread_cpu().is_some() {
        assert!(!summary.cpu_unmeasured);
    }
    assert!(
        summary
            .spans
            .iter()
            .any(|s| text(&capture, s.name) == "region_topology"
                && text(&capture, s.parent) == "region_tick"
                && s.seen == 2)
    );
    assert_eq!(view.tick_units(S::Server, Unit::Tick).len(), 1);
    assert_eq!(
        view.thread_units(S::Server, Unit::Tick, Some(workers))
            .len(),
        2
    );
    assert_eq!(
        capture
            .span_blocks
            .iter()
            .filter(|b| b.thread == workers)
            .count(),
        2
    );
}

#[test]
fn failed_and_in_flight_ticks_do_not_leak_into_a_later_capture() {
    let scratch = Scratch::new("region-restart");
    let mut perf = ServerPerf::new(0.0, 250.0);
    let feed = std::sync::Arc::new(RegionFeed::default());
    perf.start_capture(0.0, &scratch.0, options(3.0)).unwrap();
    perf.record_regions(&feed);
    let stale = feed.begin().unwrap();
    stop(&mut perf, 1.0, R::Normal).unwrap().unwrap();
    perf.start_capture(2.0, &scratch.0, options(3.0)).unwrap();
    perf.record_regions(&feed);
    stale.finish(true);
    feed.begin().unwrap().finish(false);
    run(&mut perf, 2, 3, 1, &[]);
    let saved = stop(&mut perf, 3.0, R::Normal).unwrap().unwrap();
    let capture = read(&saved.path);
    assert_eq!(capture.spans.len(), 1);
    assert_eq!(text(&capture, capture.spans[0].thread), "Server thread");
}
