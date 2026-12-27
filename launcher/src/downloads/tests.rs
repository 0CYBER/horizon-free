use super::*;
use crate::test_lock::poison_lock;
use std::{collections::HashSet, sync::atomic::AtomicUsize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
const TEST_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIICbjCCAfOgAwIBAgIQYvYybOXE42hcG2LdnC6dlTAKBggqhkjOPQQDAzB4MQsw
CQYDVQQGEwJFUzERMA8GA1UECgwIRk5NVC1SQ00xDjAMBgNVBAsMBUNlcmVzMRgw
FgYDVQRhDA9WQVRFUy1RMjgyNjAwNEoxLDAqBgNVBAMMI0FDIFJBSVogRk5NVC1S
Q00gU0VSVklET1JFUyBTRUdVUk9TMB4XDTE4MTIyMDA5MzczM1oXDTQzMTIyMDA5
MzczM1oweDELMAkGA1UEBhMCRVMxETAPBgNVBAoMCEZOTVQtUkNNMQ4wDAYDVQQL
DAVDZXJlczEYMBYGA1UEYQwPVkFURVMtUTI4MjYwMDRKMSwwKgYDVQQDDCNBQyBS
QUlaIEZOTVQtUkNNIFNFUlZJRE9SRVMgU0VHVVJPUzB2MBAGByqGSM49AgEGBSuB
BAAiA2IABPa6V1PIyqvfNkpSIeSX0oNnnvBlUdBeh8dHsVnyV0ebAAKTRBdp20LH
sbI6GA60XYyzZl2hNPk2LEnb80b8s0RpRBNm/dfF/a82Tc4DTQdxz69qBdKiQ1oK
Um8BA06Oi6NCMEAwDwYDVR0TAQH/BAUwAwEB/zAOBgNVHQ8BAf8EBAMCAQYwHQYD
VR0OBBYEFAG5L++/EYZg8k/QQW6rcx/n0m5JMAoGCCqGSM49BAMDA2kAMGYCMQCu
SuMrQMN0EfKVrRYj3k4MGuZdpSRea0R7/DjiT8ucRRcRTBQnJlU5dUoDzBOQn5IC
MQD6SmxgiHPz7riYYqnOK8LZiqZwMR2vsJRM60/G49HzYqc8/5MuB1xJAWdpEgJy
v+c=
-----END CERTIFICATE-----"#;
type Request = (String, Option<(u64, u64)>);
#[derive(Default)]
struct State {
    active: AtomicUsize,
    peak: AtomicUsize,
    accepted: AtomicUsize,
    requests: Mutex<Vec<Request>>,
    faults: AtomicUsize,
    fail_sibling: tokio::sync::Notify,
    allow_tail: tokio::sync::Notify,
}
struct Server {
    url: String,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Server {
    async fn new(data: Vec<u8>, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(State::default());
        let kept = state.clone();
        let data = Arc::new(data);
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    break;
                };
                kept.accepted.fetch_add(1, Relaxed);
                let state = kept.clone();
                let data = data.clone();
                tokio::spawn(async move {
                    let (read, mut write) = socket.into_split();
                    let mut read = BufReader::new(read);
                    loop {
                        let mut line = String::new();
                        if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                        let mut range = None;
                        loop {
                            line.clear();
                            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            if line == "\r\n" {
                                break;
                            }
                            if let Some(value) =
                                line.to_ascii_lowercase().strip_prefix("range: bytes=")
                            {
                                range = value.trim().split_once('-').and_then(|(a, b)| {
                                    Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))
                                });
                            }
                        }
                        let pause_after_prefix = {
                            let mut requests = state.requests.lock().unwrap();
                            let first_full = path == "/pause-after-prefix"
                                && range.is_none()
                                && !requests
                                    .iter()
                                    .any(|(seen, range)| seen == &path && range.is_none());
                            requests.push((path.clone(), range));
                            first_full
                        };
                        if (path == "/reset" && state.faults.fetch_add(1, Relaxed) == 0)
                            || path == "/reset-always"
                        {
                            return;
                        }
                        let active = state.active.fetch_add(1, Relaxed) + 1;
                        state.peak.fetch_max(active, Relaxed);
                        tokio::time::sleep(delay).await;
                        let fault = path == "/retry"
                            && range.is_some_and(|(start, _)| start > 0)
                            && state.faults.fetch_add(1, Relaxed) == 0;
                        let throttle =
                            path == "/throttle" && state.faults.fetch_add(1, Relaxed) == 0;
                        let reject = path == "/reject" && range.is_some();
                        if path == "/gated-missing" {
                            state.fail_sibling.notified().await;
                        }
                        if path == "/gated" && range.is_some_and(|(start, _)| start != 0) {
                            state.allow_tail.notified().await;
                        }
                        let (status, extra, body) = if path == "/missing"
                            || path == "/gated-missing"
                        {
                            ("404 Not Found", String::new(), Vec::new())
                        } else if path == "/redirect" {
                            ("302 Found", "Location: /file\r\n".into(), Vec::new())
                        } else if throttle {
                            (
                                "429 Too Many Requests",
                                "Retry-After: 1\r\n".into(),
                                Vec::new(),
                            )
                        } else if path == "/unavailable-always"
                            || (path == "/unavailable" && state.faults.fetch_add(1, Relaxed) == 0)
                        {
                            ("503 Service Unavailable", String::new(), Vec::new())
                        } else if fault {
                            ("503 Unavailable", String::new(), Vec::new())
                        } else if reject {
                            ("416 Range Not Satisfiable", String::new(), Vec::new())
                        } else if let Some((start, end)) = range.filter(|_| path != "/ignore") {
                            if end >= data.len() as u64 || start > end {
                                return;
                            }
                            (
                                "206 Partial Content",
                                format!(
                                    "Content-Range: bytes {}-{end}/{}\r\n",
                                    if path == "/bad-range" {
                                        start + 1
                                    } else {
                                        start
                                    },
                                    data.len()
                                ),
                                data[start as usize..=end as usize].to_vec(),
                            )
                        } else {
                            ("200 OK", String::new(), data.to_vec())
                        };
                        let connection = if pause_after_prefix {
                            "Connection: close\r\n"
                        } else {
                            ""
                        };
                        let header = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: \"fixture\"\r\n{extra}{connection}\r\n",
                            body.len()
                        );
                        if write.write_all(header.as_bytes()).await.is_err() {
                            state.active.fetch_sub(1, Relaxed);
                            return;
                        }
                        // Keep this response incomplete until the cancelled client disconnects.
                        if pause_after_prefix {
                            if write.write_all(&body[..body.len().min(1024)]).await.is_ok() {
                                let _ =
                                    tokio::time::timeout(Duration::from_secs(6), read.fill_buf())
                                        .await;
                            }
                            state.active.fetch_sub(1, Relaxed);
                            return;
                        }
                        if path == "/truncate"
                            && range.is_none()
                            && state.faults.fetch_add(1, Relaxed) == 0
                        {
                            let _ = write.write_all(&body[..body.len() / 2]).await;
                            state.active.fetch_sub(1, Relaxed);
                            return;
                        }
                        let mut body = body;
                        if path == "/corrupt" && !body.is_empty() {
                            body[0] ^= 1;
                        }
                        for chunk in body.chunks(1024) {
                            if path == "/slow" {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            if write.write_all(chunk).await.is_err() {
                                break;
                            }
                        }
                        state.active.fetch_sub(1, Relaxed);
                    }
                });
            }
        });
        Self { url, state, task }
    }
    fn artifact(&self, path: &Path, route: &str, data: &[u8]) -> Artifact {
        Artifact {
            url: format!("{}{route}", self.url),
            path: path.into(),
            sha1: format!("{:x}", Sha1::digest(data)),
            size: Some(data.len() as u64),
        }
    }
}
fn data(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}
fn config() -> Config {
    Config {
        threshold: 32 << 10,
        minimum_segment: 4 << 10,
        read_timeout: Duration::from_millis(200),
        retries: 2,
        ..Config::default()
    }
}
#[tokio::test]
#[ignore = "daily"]
async fn thousands_of_assets_are_bounded_and_connections_reused() {
    let body = data(256);
    let server = Server::new(body.clone(), Duration::from_millis(2)).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        files: 16,
        connections: 7,
        per_host: 3,
        ..config()
    })
    .unwrap();
    let cancel = AtomicBool::new(false);
    let artifacts: Vec<_> = (0..2000)
        .map(|i| server.artifact(&dir.path().join(i.to_string()), "/file", &body))
        .collect();
    engine.batch(&artifacts, &cancel, &|_| {}).await.unwrap();
    assert_eq!(fs::read(&artifacts[1999].path).await.unwrap(), body);
    assert!(server.state.peak.load(Relaxed) <= 3);
    assert!(server.state.peak.load(Relaxed) > 1);
    assert!(server.state.accepted.load(Relaxed) < 20);
    let progress = engine.progress();
    assert_eq!(
        (progress.completed, progress.pending, progress.failed),
        (2000, 0, 0)
    );
    assert_eq!(progress.verified_bytes, 2000 * 256);
    assert_eq!(progress.connections, 0);
}
#[tokio::test]
#[ignore = "daily"]
async fn segmented_transfers_validate_and_fallback_without_corrupt_output() {
    let body = data(128 << 10);
    let server = Server::new(body.clone(), Duration::from_millis(2)).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        connections: 4,
        per_host: 3,
        ..config()
    })
    .unwrap();
    let cancel = AtomicBool::new(false);
    for route in ["/file", "/ignore", "/reject", "/bad-range", "/retry"] {
        let artifact = server.artifact(&dir.path().join(&route[1..]), route, &body);
        engine.download(&artifact, &cancel).await.unwrap();
        assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    }
    assert!(server.state.peak.load(Relaxed) <= 3);
    assert!(engine.progress().retried > 0);
    let requests = server.state.requests.lock().unwrap();
    assert!(requests
        .iter()
        .any(|(p, r)| p == "/file" && r.is_some_and(|(a, _)| a > 0)));
}
#[tokio::test]
async fn a_file_system_that_cannot_preallocate_gets_an_ordinary_download() {
    use std::io::ErrorKind::{InvalidInput, Unsupported};
    let body = data(128 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    for (name, kind) in [("unsupported", Unsupported), ("invalid", InvalidInput)] {
        *engine.metrics.counters.set_len_error.lock().unwrap() = Some(kind);
        let artifact = server.artifact(&dir.path().join(name), "/file", &body);
        engine
            .download(&artifact, &AtomicBool::new(false))
            .await
            .unwrap();
        assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    }
}
#[tokio::test]
async fn a_full_disk_says_what_is_still_needed_and_keeps_the_part_for_a_resume() {
    let body = data(3 << 20);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        threshold: 16 << 20,
        read_timeout: Duration::from_secs(10),
        ..config()
    })
    .unwrap();
    let artifact = server.artifact(&dir.path().join("file"), "/file", &body);
    *engine.metrics.counters.disk_room.lock().unwrap() = Some(2 << 20);
    let error = engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap_err();
    let said = format!(
        "Not enough disk space in {}: 1 MB more is needed.",
        dir.path().display()
    );
    assert!(error.contains(&said), "{error}");
    let partial = PartialPaths::for_artifact(dir.path(), &artifact);
    assert_eq!(fs::read(&partial.data).await.unwrap(), body[..2 << 20]);

    *engine.metrics.counters.disk_room.lock().unwrap() = None;
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    assert_eq!(
        server.state.requests.lock().unwrap().last().unwrap().1,
        Some((2 << 20, (3 << 20) - 1))
    );
}
#[tokio::test]
async fn one_stream_resumes_its_part_where_the_file_system_cannot_preallocate() {
    let body = data(128 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let artifact = server.artifact(&dir.path().join("file"), "/file", &body);
    *engine.metrics.counters.set_len_error.lock().unwrap() = Some(std::io::ErrorKind::Unsupported);
    *engine.metrics.counters.disk_room.lock().unwrap() = Some(64 << 10);
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap_err();
    *engine.metrics.counters.disk_room.lock().unwrap() = None;
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    assert_eq!(
        server.state.requests.lock().unwrap().last().unwrap().1,
        Some((64 << 10, (128 << 10) - 1))
    );
}
#[tokio::test]
#[ignore = "daily"]
async fn transient_disconnect_resumes_only_validated_ranges() {
    let body = data(16 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let artifact = server.artifact(&dir.path().join("resumed"), "/truncate", &body);
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    assert!(server
        .state
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|(_, r)| r.is_some_and(|(start, _)| start == 8192)));
    assert!(engine.progress().retried > 0);
}
#[tokio::test]
#[ignore = "daily"]
async fn corrupt_cache_is_repaired_duplicates_coalesce_and_bad_hashes_never_publish() {
    let body = data(1024);
    let server = Server::new(body.clone(), Duration::from_millis(10)).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let artifact = server.artifact(&dir.path().join("cached"), "/file", &body);
    fs::write(&artifact.path, vec![0; 1024]).await.unwrap();
    let cancel = AtomicBool::new(false);
    let (a, b) = tokio::join!(
        engine.download(&artifact, &cancel),
        engine.download(&artifact, &cancel)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(server.state.requests.lock().unwrap().len(), 1);
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    let bad = server.artifact(&dir.path().join("bad"), "/corrupt", &body);
    assert!(engine
        .download(&bad, &cancel)
        .await
        .unwrap_err()
        .contains("SHA-1"));
    assert!(!bad.path.exists());
    engine.download(&artifact, &cancel).await.unwrap();
    assert_eq!(server.state.requests.lock().unwrap().len(), 2);
}
#[tokio::test]
#[ignore = "daily"]
async fn cancellation_and_inactivity_release_resources_and_cleanup() {
    let body = data(128 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let artifact = server.artifact(&dir.path().join("cancelled"), "/slow", &body);
    let cancel = AtomicBool::new(false);
    let stop = async {
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel.store(true, Relaxed);
    };
    let (result, _) = tokio::join!(engine.download(&artifact, &cancel), stop);
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert!(!artifact.path.exists());
    let partial = PartialPaths::for_artifact(dir.path(), &artifact);
    assert!(partial.data.exists());
    assert_eq!(engine.progress().connections, 0);
    let slow = Server::new(body.clone(), Duration::from_millis(80)).await;
    let stalled = slow.artifact(&dir.path().join("stalled"), "/file", &body);
    let engine = Downloader::new(Config {
        read_timeout: Duration::from_millis(10),
        retries: 0,
        ..config()
    })
    .unwrap();
    assert!(engine
        .download(&stalled, &AtomicBool::new(false))
        .await
        .is_err());
    assert!(!stalled.path.exists());
}
#[tokio::test]
#[ignore = "daily"]
async fn rate_limits_wait_and_permanent_failures_do_not_retry() {
    let body = data(64);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    engine
        .download(
            &server.artifact(&dir.path().join("limited"), "/throttle", &body),
            &cancel,
        )
        .await
        .unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(engine.progress().retried, 1);
    assert!(engine
        .download(
            &server.artifact(&dir.path().join("gone"), "/missing", &body),
            &cancel
        )
        .await
        .unwrap_err()
        .contains("404"));
    assert_eq!(engine.progress().retried, 1);
}
#[tokio::test]
async fn metadata_waiting_for_retry_after_still_retries() {
    let body = data(64);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let engine = Downloader::new(Config {
        retries: 1,
        ..config()
    })
    .unwrap();
    let start = Instant::now();
    let got = engine
        .metadata(&format!("{}/throttle", server.url), &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(got, body);
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(engine.progress().retried, 1);
}

#[tokio::test]
async fn early_resets_and_503s_retry_promptly() {
    let body = data(64);
    let dir = tempfile::tempdir().unwrap();
    for (route, name) in [("/reset", "reset"), ("/unavailable", "503")] {
        let server = Server::new(body.clone(), Duration::ZERO).await;
        let engine = Downloader::new(config()).unwrap();
        let artifact = server.artifact(&dir.path().join(name), route, &body);
        let start = Instant::now();
        engine
            .download(&artifact, &AtomicBool::new(false))
            .await
            .unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_millis(200), "{route}: {elapsed:?}");
        assert_eq!(fs::read(&artifact.path).await.unwrap(), body, "{route}");
        assert_eq!(server.state.requests.lock().unwrap().len(), 2, "{route}");
        assert_eq!(engine.progress().retried, 1, "{route}");
    }
}

#[tokio::test]
async fn retrying_files_wait_for_retry_after_without_holding_a_file_slot() {
    let body = data(64);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        files: 1,
        ..config()
    })
    .unwrap();
    let limited = server.artifact(&dir.path().join("limited"), "/throttle", &body);
    let fast = server.artifact(&dir.path().join("fast"), "/file", &body);
    let artifacts = [limited.clone(), fast.clone()];
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let batch = engine.batch(&artifacts, &cancel, &|_| {});
    let observe = async {
        let wait = Instant::now();
        loop {
            if fast.path.exists() {
                return Some(wait.elapsed());
            }
            if wait.elapsed() >= Duration::from_millis(500) {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let (result, fast_elapsed) = tokio::join!(batch, observe);
    result.unwrap();
    let fast_elapsed = fast_elapsed.expect("queued file was blocked by the retrying file slot");
    assert!(
        fast_elapsed < Duration::from_millis(500),
        "{fast_elapsed:?}"
    );
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(fs::read(&limited.path).await.unwrap(), body);
    assert_eq!(fs::read(&fast.path).await.unwrap(), body);
    assert_eq!(engine.progress().retried, 1);
}

#[tokio::test]
async fn a_retry_gets_its_slot_back_while_the_same_file_is_asked_for_twice() {
    let body = data(64);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        files: 1,
        ..config()
    })
    .unwrap();
    let artifact = server.artifact(&dir.path().join("same"), "/unavailable", &body);
    let cancel = AtomicBool::new(false);
    let both = async {
        tokio::join!(
            engine.download(&artifact, &cancel),
            engine.download(&artifact, &cancel)
        )
    };
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), both)
        .await
        .expect("the two downloads wait for each other");
    first.unwrap();
    second.unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
}

#[tokio::test]
async fn repeated_transient_failures_stop_at_the_retry_limit_with_backoff() {
    let body = data(64);
    let dir = tempfile::tempdir().unwrap();
    for (route, name) in [("/reset-always", "reset"), ("/unavailable-always", "503")] {
        let server = Server::new(body.clone(), Duration::ZERO).await;
        let engine = Downloader::new(config()).unwrap();
        let artifact = server.artifact(&dir.path().join(name), route, &body);
        let start = Instant::now();
        let error = engine
            .download(&artifact, &AtomicBool::new(false))
            .await
            .unwrap_err();
        let elapsed = start.elapsed();
        if name == "503" {
            assert!(error.contains("503"), "{route}: {error}");
        }
        assert!(!error.is_empty(), "{route}");
        assert_eq!(server.state.requests.lock().unwrap().len(), 3, "{route}");
        assert_eq!(engine.progress().retried, 2, "{route}");
        assert!(
            elapsed >= Duration::from_millis(400),
            "{route}: {elapsed:?}"
        );
        assert!(elapsed < Duration::from_secs(2), "{route}: {elapsed:?}");
        assert!(!artifact.path.exists(), "{route}");
    }
}

#[test]
fn retry_after_seconds_and_dates_are_bounded() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for value in [
        "86400".to_owned(),
        u64::MAX.to_string(),
        httpdate::fmt_http_date(now + Duration::from_secs(86400)),
    ] {
        assert_eq!(retry_after(&value, now), Duration::from_secs(60));
    }
    assert_eq!(retry_after("5", now), Duration::from_secs(5));
    assert_eq!(
        retry_after(&httpdate::fmt_http_date(now + Duration::from_secs(7)), now),
        Duration::from_secs(7)
    );
    assert_eq!(
        retry_after(&httpdate::fmt_http_date(now - Duration::from_secs(1)), now),
        Duration::ZERO
    );
    assert_eq!(retry_after("invalid", now), Duration::ZERO);
}
#[tokio::test]
#[ignore = "daily"]
async fn metadata_never_follows_an_insecure_redirect() {
    let server = Server::new(data(64), Duration::ZERO).await;
    let engine = Downloader::new(config()).unwrap();
    let error = engine
        .metadata(&format!("{}/redirect", server.url), &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert!(error.contains("HTTPS"));
    assert_eq!(
        server.state.requests.lock().unwrap().as_slice(),
        &[("/redirect".into(), None)]
    );
    let secure = Url::parse("https://example.invalid/version").unwrap();
    assert_eq!(
        redirect_target(&secure, "/next").unwrap().as_str(),
        "https://example.invalid/next"
    );
    for target in [
        "http://example.invalid/next",
        "file:///tmp/version",
        "ftp://example.invalid/version",
    ] {
        assert!(redirect_target(&secure, target).is_err());
    }
}

#[test]
fn an_initial_plain_http_url_is_refused_before_any_request() {
    let engine = Downloader::new(config()).unwrap();
    for url in [
        "http://example.invalid/version.json",
        "http://maven.example/org/x.jar",
        "ftp://example.invalid/x",
    ] {
        let error = run(engine.metadata(url, &AtomicBool::new(false))).unwrap_err();
        assert!(error.contains("HTTPS"), "{url}: {error}");
    }
    // Loopback http stays fetchable: every fixture server above serves on it.
    assert!(crate::proxy::secure_url("http://127.0.0.1:8130/file"));
    assert!(crate::proxy::secure_url("https://example.invalid/file"));
}

#[tokio::test]
#[ignore = "daily"]
async fn missing_or_malformed_hashes_never_reuse_cache_or_start_a_request() {
    let body = data(64);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let mut artifact = server.artifact(&dir.path().join("file"), "/file", &body);
    for cached in [false, true] {
        if cached {
            fs::write(&artifact.path, &body).await.unwrap();
        }
        for hash in ["", "abc", &"g".repeat(40)] {
            artifact.sha1 = hash.into();
            assert!(engine
                .download(&artifact, &AtomicBool::new(false))
                .await
                .unwrap_err()
                .contains("SHA-1"));
        }
        assert_eq!(artifact.path.exists(), cached);
    }
    assert!(server.state.requests.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
#[tokio::test]
#[ignore = "daily"]
async fn startup_sweep_only_removes_generated_files_from_exited_processes() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let dead = child.id();
    child.wait().unwrap();
    assert!(!crate::backend::process_alive(dead));
    let dir = tempfile::tempdir().unwrap();
    let stale = dir.path().join(format!(".horizon-download-{dead}-a.part"));
    let live = dir
        .path()
        .join(format!(".horizon-download-{}-b.part", std::process::id()));
    let unrelated = dir
        .path()
        .join(format!(".horizon-download-{dead}-not-hex.part"));
    let directory = dir.path().join(format!(".horizon-download-{dead}-c.part"));
    for path in [&stale, &live, &unrelated] {
        fs::write(path, b"partial").await.unwrap();
    }
    fs::create_dir(&directory).await.unwrap();
    #[cfg(unix)]
    let link = {
        let link = dir.path().join(format!(".horizon-download-{dead}-d.part"));
        std::os::unix::fs::symlink(&live, &link).unwrap();
        link
    };
    let server = Server::new(data(64), Duration::ZERO).await;
    let artifact = server.artifact(&dir.path().join("cached"), "/file", &data(64));
    fs::write(&artifact.path, data(64)).await.unwrap();
    let engine = Downloader::new(config()).unwrap();
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert!(!stale.exists());
    assert!(live.exists() && unrelated.exists() && directory.is_dir());
    #[cfg(unix)]
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(server.state.requests.lock().unwrap().is_empty());
    // Sessions share the once-per-directory startup sweep.
    fs::write(&stale, b"later").await.unwrap();
    engine
        .session()
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert!(stale.exists());
}
/// Run each mode in a fresh test process; /usr/bin/time measures its peak RSS separately.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn benchmark_download_pipeline() {
    let mode = std::env::var("HORIZON_DOWNLOAD_BENCH_MODE").unwrap_or_else(|_| "parallel".into());
    let body = data(1024);
    let server = Server::new(body.clone(), Duration::from_millis(5)).await;
    let dir = tempfile::tempdir().unwrap();
    let artifacts: Vec<_> = (0..2000)
        .map(|i| server.artifact(&dir.path().join(i.to_string()), "/file", &body))
        .collect();
    let start = Instant::now();
    if mode == "parallel" {
        Downloader::new(Config::default())
            .unwrap()
            .batch(&artifacts, &AtomicBool::new(false), &|_| {})
            .await
            .unwrap();
    } else {
        let workers = if mode == "original" { 8 } else { 1 };
        let files = artifacts.clone();
        tokio::task::spawn_blocking(move || {
            let next = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    let files = &files;
                    let next = &next;
                    scope.spawn(move || {
                        while let Some(file) = files.get(next.fetch_add(1, Relaxed)) {
                            let mut body = Vec::new();
                            std::io::Read::read_to_end(
                                &mut ureq::AgentBuilder::new()
                                    .build()
                                    .get(&file.url)
                                    .call()
                                    .unwrap()
                                    .into_reader(),
                                &mut body,
                            )
                            .unwrap();
                            assert_eq!(format!("{:x}", Sha1::digest(&body)), file.sha1);
                            std::fs::write(&file.path, body).unwrap();
                        }
                    });
                }
            });
        })
        .await
        .unwrap();
    }
    let elapsed = start.elapsed().as_secs_f64();
    for file in artifacts {
        assert_eq!(fs::read(file.path).await.unwrap(), body);
    }
    println!(
        "DOWNLOAD_BENCH mode={mode} files=2000 bytes={} seconds={elapsed:.4} mib_s={:.4} accepted_connections={} peak_requests={}",
        2000 * body.len(),
        (2000 * body.len()) as f64 / (1 << 20) as f64 / elapsed,
        server.state.accepted.load(Relaxed),
        server.state.peak.load(Relaxed)
    );
}
#[tokio::test]
#[ignore = "daily"]
async fn global_budget_covers_two_hosts_metadata_and_segment_streams() {
    let body = data(64 << 10);
    let a = Server::new(body.clone(), Duration::from_millis(5)).await;
    let b = Server::new(body.clone(), Duration::from_millis(5)).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        connections: 3,
        per_host: 2,
        ..config()
    })
    .unwrap();
    let cancel = AtomicBool::new(false);
    let artifacts: Vec<_> = (0..12)
        .map(|i| {
            if i % 2 == 0 { &a } else { &b }.artifact(
                &dir.path().join(i.to_string()),
                "/file",
                &body,
            )
        })
        .collect();
    let done = AtomicBool::new(false);
    let peak = AtomicUsize::new(0);
    let monitor = async {
        while !done.load(Relaxed) {
            peak.fetch_max((engine.progress().connections) as usize, Relaxed);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let download = async {
        let metadata_url = format!("{}/file", a.url);
        let (files, metadata) = tokio::join!(
            engine.batch(&artifacts, &cancel, &|_| {}),
            engine.metadata(&metadata_url, &cancel)
        );
        files.unwrap();
        assert_eq!(metadata.unwrap(), body);
        done.store(true, Relaxed);
    };
    tokio::join!(download, monitor);
    assert!(peak.load(Relaxed) <= 3);
    assert!(peak.load(Relaxed) > 1);
    assert!(a.state.peak.load(Relaxed) <= 2);
    assert!(b.state.peak.load(Relaxed) <= 2);
}
#[test]
fn http_installation_matches_the_existing_layout_and_runtime() {
    let body = br#"{"objects":{}}"#.to_vec();
    let server = run(Server::new(body.clone(), Duration::ZERO));
    let legacy = tempfile::tempdir().unwrap();
    let concurrent = tempfile::tempdir().unwrap();
    let hash = format!("{:x}", Sha1::digest(&body));
    let file = |route: &str| serde_json::json!({"url":format!("{}{route}",server.url),"sha1":hash,"size":body.len(),"path":"org/fake/library.jar"});
    let manifest=serde_json::json!({"downloads":{"client":file("/client")},"libraries":[{"downloads":{"artifact":file("/library")}}],"assetIndex":{"id":"test","url":format!("{}/index",server.url),"sha1":hash,"size":body.len()}}).to_string();
    let pins = crate::sources::Pins::for_version(
        "test",
        &format!("{:x}", Sha1::digest(manifest.as_bytes())),
    );
    let cancel = AtomicBool::new(false);
    let fetch = |url: &str| {
        Ok(if url.ends_with("test.json") {
            manifest.as_bytes().to_vec()
        } else {
            body.clone()
        })
    };
    crate::mojang::download(&pins, legacy.path(), "osx", 2, &fetch, &cancel, &|_| {}).unwrap();
    crate::mojang::download_http(
        &pins,
        concurrent.path(),
        "osx",
        16,
        &fetch,
        &cancel,
        &|_| {},
    )
    .unwrap();
    for path in [
        "versions/test/test.json",
        "versions/test/test.jar",
        "libraries/org/fake/library.jar",
        "assets/indexes/test.json",
    ] {
        assert_eq!(
            std::fs::read(legacy.path().join(path)).unwrap(),
            std::fs::read(concurrent.path().join(path)).unwrap()
        );
    }
    let platform = crate::mojang::java_platform().unwrap();
    let runtime_manifest=serde_json::json!({"files":{"bin/java":{"type":"file","executable":true,"downloads":{"raw":file("/java")}}}}).to_string();
    let index=serde_json::json!({platform:{"test-runtime":[{"version":{"name":"test"},"manifest":{"url":"https://manifest.test/runtime","sha1":format!("{:x}",Sha1::digest(runtime_manifest.as_bytes()))}}]}}).to_string();
    let runtime_fetch = |url: &str| {
        Ok(if url.ends_with("all.json") {
            index.as_bytes().to_vec()
        } else if url == "https://manifest.test/runtime" {
            runtime_manifest.as_bytes().to_vec()
        } else {
            body.clone()
        })
    };
    let old = crate::mojang::java_runtime(
        "test-runtime",
        legacy.path(),
        2,
        &runtime_fetch,
        &cancel,
        &|_| {},
    )
    .unwrap();
    let new = crate::mojang::java_runtime_http(
        "test-runtime",
        concurrent.path(),
        16,
        &runtime_fetch,
        &cancel,
        &|_| {},
    )
    .unwrap();
    assert_eq!(
        std::fs::read(old.join("bin/java")).unwrap(),
        std::fs::read(new.join("bin/java")).unwrap()
    );
}

#[tokio::test]
#[ignore = "daily"]
async fn range_probes_honor_retry_after_before_any_followup_request() {
    let body = data(64 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let artifact = server.artifact(&dir.path().join("probe-limited"), "/throttle", &body);
    let start = Instant::now();
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(engine.progress().retried, 1);
    assert_eq!(server.state.requests.lock().unwrap()[0].1, Some((0, 0)));
}
#[tokio::test]
#[ignore = "daily"]
async fn unknown_size_disconnect_restarts_without_appending_the_whole_response() {
    let body = data(16 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let mut artifact = server.artifact(&dir.path().join("unknown-size"), "/truncate", &body);
    artifact.size = None;
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    assert!(server
        .state
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|(_, range)| range.is_none()));
}
#[test]
fn cancelled_install_does_not_cancel_independent_metadata() {
    let server = run(Server::new(b"metadata".to_vec(), Duration::ZERO));
    crate::mojang::CANCEL.store(true, Relaxed);
    let url = format!("{}/file", server.url);
    let result = get_bytes(&url);
    let prepare = AtomicBool::new(false);
    let prepared = install_metadata_with(&url, &prepare);
    crate::mojang::CANCEL.store(false, Relaxed);
    assert_eq!(result.unwrap(), b"metadata");
    assert_eq!(prepared.unwrap(), b"metadata");
    prepare.store(true, Relaxed);
    assert!(install_metadata_with(&url, &prepare).is_err());
    assert_eq!(install_metadata(&url).unwrap(), b"metadata");
}
#[tokio::test]
#[ignore = "daily"]
async fn socks_proxy_resolves_hostnames_remotely_like_the_previous_transport() {
    for scheme in ["socks", "socks5", "socks5h"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let proxy = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut greeting = [0; 3];
            socket.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            socket.write_all(&[5, 0]).await.unwrap();
            let mut request = [0; 4];
            socket.read_exact(&mut request).await.unwrap();
            assert_eq!(request, [5, 1, 0, 3]);
            let length = socket.read_u8().await.unwrap();
            let mut host = vec![0; length as usize];
            socket.read_exact(&mut host).await.unwrap();
            let _port = socket.read_u16().await.unwrap();
            socket
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
                .await
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nproxy")
                .await
                .unwrap();
            String::from_utf8(host).unwrap()
        });
        let client = Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::all(proxy_address(format!("{scheme}://{address}"))).unwrap())
            .build()
            .unwrap();
        assert_eq!(
            client
                .get("http://only-the-proxy-knows.invalid/file")
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap(),
            "proxy"
        );
        assert_eq!(proxy.await.unwrap(), "only-the-proxy-knows.invalid");
    }
}
#[tokio::test]
#[ignore = "daily"]
async fn successive_jobs_reset_progress_and_share_budgets() {
    let body = data(64 << 10);
    let server = Server::new(body.clone(), Duration::from_millis(10)).await;
    let dir = tempfile::tempdir().unwrap();
    let pool = Downloader::new(Config {
        connections: 2,
        files: 1,
        ..config()
    })
    .unwrap();
    let first = pool.session();
    let cancel = AtomicBool::new(false);
    first
        .download(
            &server.artifact(&dir.path().join("first"), "/file", &body),
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(first.progress().completed, 1);
    let second = pool.session();
    assert_eq!(
        (
            second.progress().completed,
            second.progress().downloaded_bytes
        ),
        (0, 0)
    );
    assert!(second.progress().elapsed < first.progress().elapsed);
    let one = server.artifact(&dir.path().join("next"), "/file", &body);
    let two = server.artifact(&dir.path().join("other"), "/file", &body);
    let third = pool.session();
    let (a, b) = tokio::join!(
        second.download(&one, &cancel),
        third.download(&two, &cancel)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(second.progress().completed, 1);
    assert_eq!(third.progress().completed, 1);
    assert_eq!(first.progress().completed, 1);
    assert!(server.state.peak.load(Relaxed) <= 2);
}
#[tokio::test]
#[ignore = "daily"]
async fn required_failures_abort_queued_and_active_siblings() {
    let body = data(128 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let cancel = AtomicBool::new(false);
    let artifacts = [
        server.artifact(&dir.path().join("missing"), "/missing", &body),
        server.artifact(&dir.path().join("slow"), "/slow", &body),
    ];
    let start = Instant::now();
    assert!(engine.batch(&artifacts, &cancel, &|_| {}).await.is_err());
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(engine.progress().connections, 0);
    assert_eq!(engine.progress().pending, 0);
    assert_eq!(engine.progress().failed, 2);
    assert!(!artifacts[0].path.exists());
    assert!(!artifacts[1].path.exists());
}

#[tokio::test]
#[ignore = "daily"]
async fn changing_proxy_routes_never_reuses_a_previous_hosts_keepalive_pool() {
    let direct = Server::new(b"direct".to_vec(), Duration::ZERO).await;
    let proxy_a = Server::new(b"proxy-a".to_vec(), Duration::ZERO).await;
    let proxy_b = Server::new(b"proxy-b".to_vec(), Duration::ZERO).await;
    let engine = Downloader::new(config()).unwrap();
    let url = format!("{}/file", direct.url);
    for (proxy, expected) in [
        (None, "direct"),
        (Some(proxy_a.url.clone()), "proxy-a"),
        (Some(proxy_b.url.clone()), "proxy-b"),
        (None, "direct"),
    ] {
        let client = engine.client_for_proxy(proxy).unwrap();
        assert_eq!(
            client.get(&url).send().await.unwrap().text().await.unwrap(),
            expected
        );
    }
    assert_eq!(direct.state.accepted.load(Relaxed), 1);
    assert_eq!(proxy_a.state.accepted.load(Relaxed), 1);
    assert_eq!(proxy_b.state.accepted.load(Relaxed), 1);
    assert!(proxy_a.state.requests.lock().unwrap()[0]
        .0
        .starts_with("http://"));
    assert!(engine
        .client_for_proxy(Some("socks3://127.0.0.1:9".into()))
        .is_err());
}

#[test]
fn a_poisoned_client_cache_recovers_for_the_next_request() {
    let engine = Downloader::new(config()).unwrap();
    poison_lock(&engine.clients);
    // The direct client is read back through the recovered lock.
    assert!(engine.client_for_proxy(None).is_ok());
    // And a proxied one is built and cached through it too.
    let proxied = "http://127.0.0.1:9".to_owned();
    assert!(engine.client_for_proxy(Some(proxied.clone())).is_ok());
    assert!(engine.client_for_proxy(Some(proxied)).is_ok());
    // The visible-metrics slot recovers the same way, on a slot of its own.
    let metrics = Arc::new(Metrics {
        counters: Counters::default(),
        started: Instant::now(),
    });
    metrics.counters.active.fetch_add(1, Relaxed);
    let visible = Mutex::new(Some(Arc::downgrade(&metrics)));
    assert_eq!(
        current_progress_in(&visible).map(|p| p.active),
        Some(1),
        "shown before the poison"
    );
    poison_lock(&visible);
    assert_eq!(
        current_progress_in(&visible).map(|p| p.active),
        Some(1),
        "still shown through the recovered lock"
    );
    *visible.lock().unwrap_or_else(|e| e.into_inner()) = None;
    assert!(current_progress_in(&visible).is_none());
}

#[tokio::test]
async fn single_stream_verifies_from_streaming_digest_without_readback() {
    let body = data(16 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(config()).unwrap();
    let cancel = AtomicBool::new(false);

    // Fresh single-stream download verifies from the streaming SHA-1 digest with 0 read-backs.
    let single = server.artifact(&dir.path().join("single"), "/file", &body);
    engine.download(&single, &cancel).await.unwrap();
    assert_eq!(fs::read(&single.path).await.unwrap(), body);
    assert_eq!(engine.metrics.counters.readbacks.load(Relaxed), 0);

    // Full restart from byte 0 (unknown size truncated mid-stream) resets hasher and still avoids read-back.
    let mut restarted = server.artifact(&dir.path().join("restarted"), "/truncate", &body);
    restarted.size = None;
    engine.download(&restarted, &cancel).await.unwrap();
    assert_eq!(fs::read(&restarted.path).await.unwrap(), body);
    assert_eq!(engine.metrics.counters.readbacks.load(Relaxed), 0);

    // Segmented transfer still verifies via read-back.
    let big = data(64 << 10);
    let big_server = Server::new(big.clone(), Duration::ZERO).await;
    let segmented = big_server.artifact(&dir.path().join("segmented"), "/file", &big);
    engine.download(&segmented, &cancel).await.unwrap();
    assert_eq!(fs::read(&segmented.path).await.unwrap(), big);
    assert_eq!(engine.metrics.counters.readbacks.load(Relaxed), 1);
}

async fn cancel_after_partial_progress(engine: &Downloader, artifact: &Artifact) {
    let cancel = AtomicBool::new(false);
    let stop = async {
        // The writer can buffer the whole prefix until cancellation flushes it.
        while engine.metrics.counters.bytes.load(Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.store(true, Relaxed);
    };
    let (first, _) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(engine.download(artifact, &cancel), stop)
    })
    .await
    .expect("the download should receive partial bytes and cancel");
    assert_eq!(first.unwrap_err(), CANCELLED);
}

#[tokio::test]
async fn cancelled_single_stream_keeps_partial_and_resumes_without_refetching() {
    let body = data(16 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        read_timeout: Duration::from_secs(10),
        ..config()
    })
    .unwrap();
    let artifact = server.artifact(
        &dir.path().join("single-resume"),
        "/pause-after-prefix",
        &body,
    );
    let partial = PartialPaths::for_artifact(dir.path(), &artifact);

    cancel_after_partial_progress(&engine, &artifact).await;
    assert!(!artifact.path.exists());
    assert!(partial.data.exists(), "partial data file should be kept");
    assert!(partial.meta.exists(), "partial metadata should be kept");
    let saved_len = fs::metadata(&partial.data).await.unwrap().len();
    assert!(
        saved_len > 0 && saved_len < body.len() as u64,
        "expected partial progress, got {saved_len}/{}",
        body.len()
    );

    let requests_before = server.state.requests.lock().unwrap().len();
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    assert!(!partial.data.exists(), "partial data cleaned up on publish");
    assert!(!partial.meta.exists(), "partial meta cleaned up on publish");
    assert_eq!(
        engine.metrics.counters.readbacks.load(Relaxed),
        1,
        "resumed transfer must verify via read-back"
    );

    let requests = server.state.requests.lock().unwrap();
    let resume_requests = &requests[requests_before..];
    assert_eq!(resume_requests.len(), 1);
    assert_eq!(
        resume_requests[0].1,
        Some((saved_len, body.len() as u64 - 1)),
        "resume should request only remaining bytes"
    );
}

pub(super) struct CheckpointGate {
    entered: tokio::sync::oneshot::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}
impl CheckpointGate {
    pub(super) fn pause(self) {
        self.entered.send(()).unwrap();
        self.release.recv_timeout(Duration::from_secs(10)).unwrap();
    }
}

#[tokio::test]
async fn failed_batch_holds_destination_until_checkpoint_finishes() {
    let body = data(32 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        segments: 2,
        minimum_segment: 8 << 10,
        read_timeout: Duration::from_secs(10),
        ..config()
    })
    .unwrap();
    let cancel = AtomicBool::new(false);
    let items = [
        server.artifact(&dir.path().join("target"), "/gated", &body),
        server.artifact(&dir.path().join("missing"), "/gated-missing", &body),
    ];
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (resume, release) = std::sync::mpsc::channel();
    *engine.metrics.counters.checkpoint_gate.lock().unwrap() =
        Some(CheckpointGate { entered, release });

    // Only the first 8 KiB can finish. Fail the sibling while its snapshot is blocked.
    let fail = async {
        paused.await.unwrap();
        server.state.fail_sibling.notify_one();
    };
    let (result, ()) = tokio::join!(engine.batch(&items, &cancel, &|_| {}), fail);
    assert!(result.unwrap_err().contains("gated-missing"));
    server.state.allow_tail.notify_waiters();

    let next = server.artifact(&items[0].path, "/resume", &body);
    let successor = engine.download(&next, &cancel);
    tokio::pin!(successor);
    let other = server.artifact(&dir.path().join("other"), "/ignore", &body);
    tokio::select! {
        biased;
        result = &mut successor => panic!("successor overlapped checkpoint: {result:?}"),
        result = engine.download(&other, &cancel) => result.unwrap(),
    }
    assert_eq!(fs::read(&other.path).await.unwrap(), body);
    assert_eq!(engine.progress().active, 0);
    resume.send(()).unwrap();
    successor.await.unwrap();
    assert_eq!(fs::read(&next.path).await.unwrap(), body);
    let mut ranges: Vec<_> = server
        .state
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path == "/resume")
        .map(|(_, range)| range.unwrap())
        .collect();
    ranges.sort_unstable();
    assert_eq!(
        ranges,
        [(0, 0), (8192, 16383), (16384, 24575), (24576, 32767)]
    );
}

#[tokio::test]
async fn cancelled_segmented_keeps_partial_and_resumes_only_incomplete_segments() {
    let body = data(64 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        segments: 2,
        threshold: 32 << 10,
        minimum_segment: 8 << 10,
        ..config()
    })
    .unwrap();
    let artifact = server.artifact(&dir.path().join("seg-resume"), "/slow", &body);
    let partial = PartialPaths::for_artifact(dir.path(), &artifact);

    // Wait until at least one 8 KiB segment finishes (~80ms at 10ms/KiB) before cancelling.
    let cancel = AtomicBool::new(false);
    let stop = async {
        loop {
            if let Some(meta) = load_meta(&partial.meta, &artifact).await {
                if !meta.completed.is_empty() {
                    cancel.store(true, Relaxed);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    };
    let (first, _) = tokio::join!(engine.download(&artifact, &cancel), stop);
    assert_eq!(first.unwrap_err(), CANCELLED);
    assert!(!artifact.path.exists());
    let meta = load_meta(&partial.meta, &artifact)
        .await
        .expect("segmented partial meta should be persisted");
    let chunk = meta.chunk.expect("segmented chunk size");
    let completed: HashSet<u64> = meta.completed.iter().copied().collect();
    assert!(!completed.is_empty());
    assert!(completed.len() < (body.len() as u64).div_ceil(chunk) as usize);

    let requests_before = server.state.requests.lock().unwrap().len();
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    assert!(!partial.data.exists());
    assert!(!partial.meta.exists());

    let requests = server.state.requests.lock().unwrap();
    for &(_, range) in &requests[requests_before..] {
        if let Some((start, end)) = range {
            // Skip the 0-0 probe request.
            if start == 0 && end == 0 {
                continue;
            }
            let seg_index = start / chunk;
            assert!(
                !completed.contains(&seg_index),
                "already-completed segment {seg_index} (range {start}-{end}) should not be refetched"
            );
        }
    }
}

#[tokio::test]
async fn poisoned_partial_fails_checksum_cleanly_and_is_discarded() {
    let body = data(16 << 10);
    let server = Server::new(body.clone(), Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = Downloader::new(Config {
        read_timeout: Duration::from_secs(10),
        ..config()
    })
    .unwrap();
    let artifact = server.artifact(&dir.path().join("poisoned"), "/pause-after-prefix", &body);
    let partial = PartialPaths::for_artifact(dir.path(), &artifact);

    cancel_after_partial_progress(&engine, &artifact).await;
    let mut bytes = fs::read(&partial.data).await.unwrap();
    assert!(!bytes.is_empty());
    let saved_len = bytes.len() as u64;
    bytes[0] ^= 0xff;
    fs::write(&partial.data, &bytes).await.unwrap();

    // Resuming from the poisoned partial must fail checksum cleanly and discard both files.
    let requests_before = server.state.requests.lock().unwrap().len();
    let err = engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert!(err.contains("SHA-1"), "unexpected error: {err}");
    assert!(!artifact.path.exists());
    assert!(!partial.data.exists(), "poisoned partial must be discarded");
    assert!(!partial.meta.exists(), "poisoned meta must be discarded");

    // The fixture only pauses the initial full response. Retry the same URL.
    engine
        .download(&artifact, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(fs::read(&artifact.path).await.unwrap(), body);
    let requests = server.state.requests.lock().unwrap();
    assert_eq!(
        &requests[requests_before..],
        [
            (
                "/pause-after-prefix".to_owned(),
                Some((saved_len, body.len() as u64 - 1)),
            ),
            ("/pause-after-prefix".to_owned(), None),
        ]
    );
}

#[test]
fn sweep_partials_removes_stale_and_mismatched_without_touching_recent_valid() {
    let dir = tempfile::tempdir().unwrap();
    let sha1 = "a".repeat(40);
    let write_pair = |key: &str, data: &[u8], meta: Option<&str>| {
        let part = dir
            .path()
            .join(format!("{PARTIAL_PREFIX}{key}{PARTIAL_DATA_SUFFIX}"));
        let meta_path = dir
            .path()
            .join(format!("{PARTIAL_PREFIX}{key}{PARTIAL_META_SUFFIX}"));
        std::fs::write(&part, data).unwrap();
        if let Some(m) = meta {
            std::fs::write(&meta_path, m).unwrap();
        }
        (part, meta_path)
    };

    let valid_meta = serde_json::to_string(&PartialMeta {
        sha1: sha1.clone(),
        size: Some(1024),
        etag: Some("\"v1\"".into()),
        chunk: None,
        completed: Vec::new(),
    })
    .unwrap();
    let (recent_part, recent_meta) = write_pair(&"1".repeat(32), b"abc", Some(&valid_meta));
    let (orphan_part, _) = write_pair(&"2".repeat(32), b"abc", None);
    let orphan_meta = dir.path().join(format!(
        "{PARTIAL_PREFIX}{}{PARTIAL_META_SUFFIX}",
        "3".repeat(32)
    ));
    std::fs::write(&orphan_meta, &valid_meta).unwrap();
    let (oversized_part, oversized_meta) =
        write_pair(&"4".repeat(32), &vec![0; 2048], Some(&valid_meta));
    let (corrupt_part, corrupt_meta) = write_pair(&"5".repeat(32), b"abc", Some("{not json"));
    let unrelated = dir.path().join("keep.txt");
    std::fs::write(&unrelated, b"user").unwrap();
    let staged = recent_meta.with_extension("meta.next");
    std::fs::write(&staged, b"cut short").unwrap();

    // Sweep at current time: keeps recent valid partial and unrelated file, drops orphans/mismatches.
    sweep_partials_at(dir.path(), SystemTime::now(), STALE_PARTIAL_AGE);
    assert!(recent_part.exists() && recent_meta.exists());
    assert!(!orphan_part.exists());
    assert!(!orphan_meta.exists());
    assert!(!oversized_part.exists() && !oversized_meta.exists());
    assert!(!corrupt_part.exists() && !corrupt_meta.exists());
    assert!(!staged.exists());
    assert!(unrelated.exists());

    // Sweep after max_age has elapsed: removes the now-stale partial, keeps unrelated file.
    sweep_partials_at(
        dir.path(),
        SystemTime::now() + STALE_PARTIAL_AGE + Duration::from_secs(60),
        STALE_PARTIAL_AGE,
    );
    assert!(!recent_part.exists() && !recent_meta.exists());
    assert!(unrelated.exists());
}
#[test]
fn valid_sync_stops_hashing_once_the_stop_flag_is_signalled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    let body = b"already downloaded";
    std::fs::write(&path, body).unwrap();
    let sha1 = format!("{:x}", Sha1::digest(body));
    let stop = AtomicBool::new(false);
    // Unsignalled, validation is unchanged.
    assert!(
        valid_sync(&sha1, Some(body.len() as u64), &path, 8, &stop).unwrap(),
        "matching file validates"
    );
    // Signalled (the awaiting future was cancelled/dropped), hashing stops as cancelled
    // instead of running to the end of the file.
    stop.store(true, Relaxed);
    let error = valid_sync(&sha1, Some(body.len() as u64), &path, 8, &stop).unwrap_err();
    assert_eq!(error.message, CANCELLED);
}
#[test]
fn cached_client_rebuilds_when_certificate_contents_change() {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::proxy::announce(None, None);
        }
    }
    let _lock = crate::proxy::TLS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Always restore the global TLS setting, even if the test panics.
    let _restore = Restore;

    let dir = tempfile::tempdir().unwrap();
    let cert_path = dir.path().join("cert.pem");
    std::fs::write(&cert_path, TEST_PEM).unwrap();

    // Set the cert (no proxy) so `client_for_proxy` takes the non-fast path and
    // caches a cert-bearing client under a key that includes the cert's metadata.
    crate::proxy::announce(None, Some(cert_path.to_str().unwrap().to_owned()));

    let engine = Downloader::new(config()).unwrap();

    // First call: builds and caches a client.
    let _first = engine.client_for_proxy(None).unwrap();
    let key1 = engine
        .clients
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .proxy
        .as_ref()
        .map(|(k, _)| k.clone());
    assert!(key1.is_some(), "a cert-bearing client should be cached");

    // Rewrite the same path with a new mtime (same contents, same size).
    std::thread::sleep(Duration::from_millis(30));
    std::fs::write(&cert_path, TEST_PEM).unwrap();

    // Second call: the cache key must change, so the client is rebuilt.
    let _second = engine.client_for_proxy(None).unwrap();
    let key2 = engine
        .clients
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .proxy
        .as_ref()
        .map(|(k, _)| k.clone());
    assert_ne!(
        key1, key2,
        "changing the certificate file's mtime must invalidate the cached reqwest client"
    );
}
