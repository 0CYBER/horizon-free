//! `horizon-telemetry-server`: serves on `HOST`:`PORT` (default 0.0.0.0:8080), keeps its data in
//! `HORIZON_TELEMETRY_DB` (default `telemetry.sqlite3`), writes the live count and the official
//! server's down every minute
//! and does its upkeep every ten minutes.
use std::net::SocketAddr;
use std::time::Duration;

use horizon_telemetry_server::{App, Config, listen_address, router, store::Store};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let path = std::env::var("HORIZON_TELEMETRY_DB").unwrap_or_else(|_| "telemetry.sqlite3".into());
    // `HOST`: the address to listen on (127.0.0.1 on the host, where only the Cloudflare Tunnel reaches it).
    // Read lossily, so a value that isn't Unicode is refused as one that doesn't parse, not taken as unset.
    let address =
        listen_address(|name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()))
            .unwrap_or_else(|why| {
                eprintln!("horizon-telemetry-server: {why}");
                std::process::exit(1);
            });
    let store = Store::open(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let config = Config::from_env().unwrap_or_else(|why| {
        eprintln!("horizon-telemetry-server: {why}");
        std::process::exit(1);
    });
    if let Some(why) = config.client_ip_refusal() {
        eprintln!("horizon-telemetry-server: {why}");
        std::process::exit(1);
    }
    if let Some(warning) = config.client_ip_warning() {
        eprintln!("horizon-telemetry-server: WARNING: {warning}");
    }
    if std::env::var("HORIZON_TELEMETRY_AGGREGATE_DAYS").is_ok_and(|v| !v.trim().is_empty())
        && config.aggregate_days.is_none()
    {
        eprintln!(
            "horizon-telemetry-server: HORIZON_TELEMETRY_AGGREGATE_DAYS isn't a list of days from 1 to 366: \
             /v1/aggregate takes any value"
        );
    }
    let app = App::new(store, config);
    let upkeep = app.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(600));
        loop {
            every.tick().await;
            // Off the async workers: the upkeep rebuilds totals and deletes rows (SQLite, blocking).
            let worker = upkeep.clone();
            match tokio::task::spawn_blocking(move || worker.maintain()).await {
                Ok(Err(e)) => eprintln!("horizon-telemetry-server: upkeep failed: {e}"),
                Err(e) => eprintln!("horizon-telemetry-server: upkeep stopped: {e}"),
                Ok(Ok(_)) => {}
            }
            // Game reports GitHub refused before: their issues, off the async workers.
            let filing = upkeep.clone();
            let _ = tokio::task::spawn_blocking(move || filing.file_pending()).await;
        }
    });
    // The live count's history: one sample a minute (`history`).
    let recorder = app.clone();
    tokio::spawn(async move {
        // A few seconds into each minute, so each tick lands in a minute of its own.
        let into_minute = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() % 60);
        let first = tokio::time::Instant::now() + Duration::from_secs((65 - into_minute) % 60);
        let mut every = tokio::time::interval_at(first, Duration::from_secs(60));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            every.tick().await;
            let worker = recorder.clone();
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || worker.record_live()).await {
                eprintln!("horizon-telemetry-server: could not record the live count: {e}");
            }
            // The official server's count: a status ping, off the async workers.
            let official = recorder.clone();
            if let Ok(Err(e)) =
                tokio::task::spawn_blocking(move || official.record_official()).await
            {
                eprintln!("horizon-telemetry-server: could not record the official server: {e}");
            }
        }
    });
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .unwrap_or_else(|e| panic!("{address}: {e}"));
    // The address bound, not the one asked for: `PORT=0` gets a free port.
    let bound = listener.local_addr().unwrap_or(address);
    eprintln!("horizon-telemetry-server: listening on {bound}, data in {path}");
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(stop_requested())
    .await
    .unwrap_or_else(|e| panic!("{e}"));
}

/// Done at the first request to stop: Ctrl-C, SIGTERM (a service stop, `docker stop`, a deploy
/// restarting the unit) or SIGHUP (the terminal closing). The requests in flight then finish before
/// the process ends. The handlers are in place when this returns, not at the future's first poll.
#[cfg(unix)]
fn stop_requested() -> impl Future<Output = ()> {
    use tokio::signal::unix::{SignalKind, signal};
    let on = |kind| {
        signal(kind).unwrap_or_else(|e| panic!("horizon-telemetry-server: signal handler: {e}"))
    };
    let mut interrupt = on(SignalKind::interrupt());
    let mut terminate = on(SignalKind::terminate());
    let mut hangup = on(SignalKind::hangup());
    async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hangup.recv() => {}
        }
        // A request that never finishes must not hold the stop. Under `docker stop`'s 10 s.
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            std::process::exit(0);
        });
    }
}

/// Done at Ctrl-C: the only stop request there is to wait for off Unix.
#[cfg(not(unix))]
async fn stop_requested() {
    let _ = tokio::signal::ctrl_c().await;
}
