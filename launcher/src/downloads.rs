//! Bounded, streaming HTTP transfers shared by the launcher's Minecraft pipeline.
//!
//! `HORIZON_DOWNLOAD_*` settings are read once when the shared engine starts. Invalid values
//! retain defaults; `Config` also supports direct configuration. Sizes are bytes, times seconds.
//!
//! | Suffix | Default | Meaning / bounds |
//! | --- | ---: | --- |
//! | FILES | 16 | active files, 1–1024 |
//! | CONNECTIONS | 32 | global HTTP requests, 1–1024 |
//! | PER_HOST | 16 | requests per hostname, 1–1024 |
//! | SEGMENTS | 8 | range workers per large file, 1–16 |
//! | THRESHOLD | 33554432 | range-probe threshold (32 MiB) |
//! | MINIMUM_SEGMENT | 4194304 | minimum chunk (4 MiB), at least 1 |
//! | CONNECT_TIMEOUT | 10 | connection timeout, at least 1 |
//! | READ_TIMEOUT | 30 | read inactivity timeout, at least 1 |
//! | RETRIES | 5 | additional transient-error attempts |
//! | BUFFER | 131072 | buffer per stream, clamped to 64–256 KiB |
//!
//! An initial URL must use HTTPS (plain http only on the loopback, for test fixtures); redirect
//! targets must use HTTPS. Retry-After delays are capped at 60 seconds. The first retry after an
//! early reset or 5xx is prompt (small jitter); repeated failures and timeouts use bounded
//! exponential backoff, and file slots are released while waiting. Metadata automatic retries
//! stop after 60 seconds of wall time; explicit Retry-After waits are always honored. Each
//! destination directory is swept once before use for stale or mismatched partials (and legacy
//! partials whose owning process has exited).
use crate::i18n::{tr, trf};
use futures_util::{
    future::{BoxFuture, Shared},
    stream, FutureExt, StreamExt,
};
use reqwest::{header, Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc, Mutex, OnceLock, Weak,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    fs,
    io::AsyncReadExt,
    sync::{watch, OwnedSemaphorePermit, RwLock, Semaphore},
};

pub const CANCELLED: &str = "Download cancelled. Download again to go on where it stopped.";
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const METADATA_RETRY_WALL: Duration = Duration::from_secs(60);
const PROMPT_RETRY_JITTER_MS: u64 = 10;
const PARTIAL_PREFIX: &str = ".horizon-partial-";
const PARTIAL_DATA_SUFFIX: &str = ".part";
const PARTIAL_META_SUFFIX: &str = ".meta";
const STALE_PARTIAL_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
type Sweeps = HashMap<PathBuf, Shared<BoxFuture<'static, ()>>>;
const MAX_SEGMENTS: usize = 16;
const PIECES_PER_SEGMENT: usize = 4;
#[derive(Clone, Debug)]
pub struct Config {
    pub files: usize,
    pub connections: usize,
    pub per_host: usize,
    pub segments: usize,
    pub threshold: u64,
    pub minimum_segment: u64,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub retries: u32,
    pub buffer: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            files: 16,
            connections: 32,
            per_host: 16,
            segments: 8,
            threshold: 32 << 20,
            minimum_segment: 4 << 20,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(30),
            retries: 5,
            buffer: 128 << 10,
        }
    }
}
impl Config {
    pub fn from_env() -> Self {
        let mut c = Self::default();
        macro_rules! setting {
            ($field:ident,$name:literal) => {
                if let Ok(s) = std::env::var(concat!("HORIZON_DOWNLOAD_", $name)) {
                    if let Ok(n) = s.parse() {
                        c.$field = n;
                    }
                }
            };
        }
        setting!(files, "FILES");
        setting!(connections, "CONNECTIONS");
        setting!(per_host, "PER_HOST");
        setting!(segments, "SEGMENTS");
        setting!(threshold, "THRESHOLD");
        setting!(minimum_segment, "MINIMUM_SEGMENT");
        setting!(retries, "RETRIES");
        setting!(buffer, "BUFFER");
        for (name, value) in [
            ("CONNECT_TIMEOUT", &mut c.connect_timeout),
            ("READ_TIMEOUT", &mut c.read_timeout),
        ] {
            if let Ok(n) = std::env::var(format!("HORIZON_DOWNLOAD_{name}"))
                .unwrap_or_default()
                .parse::<u64>()
            {
                *value = Duration::from_secs(n.max(1));
            }
        }
        c
    }
}
#[derive(Clone, Debug)]
pub struct Artifact {
    pub url: String,
    pub path: PathBuf,
    pub sha1: String,
    pub size: Option<u64>,
}
#[derive(Default)]
struct Counters {
    submitted: AtomicU64,
    active: AtomicU64,
    connections: AtomicU64,
    completed: AtomicU64,
    failed: AtomicU64,
    retried: AtomicU64,
    bytes: AtomicU64,
    total: AtomicU64,
    verified: AtomicU64,
    file_micros: AtomicU64,
    #[cfg(test)]
    readbacks: AtomicU64,
    /// Stands in for a file system that refuses to set a file's length.
    #[cfg(test)]
    set_len_error: Mutex<Option<std::io::ErrorKind>>,
    /// Stands in for a disk with room for this many bytes of one stream.
    #[cfg(test)]
    disk_room: Mutex<Option<u64>>,
    #[cfg(test)]
    checkpoint_gate: Mutex<Option<tests::CheckpointGate>>,
}
#[derive(Clone, Debug)]
pub struct Progress {
    pub active: u64,
    pub connections: u64,
    pub completed: u64,
    pub pending: u64,
    pub failed: u64,
    pub retried: u64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub verified_bytes: u64,
    pub elapsed: Duration,
    pub last_file_elapsed: Duration,
    pub mib_per_second: f64,
}
struct Count<'a>(&'a AtomicU64);
impl<'a> Count<'a> {
    fn new(n: &'a AtomicU64) -> Self {
        n.fetch_add(1, Relaxed);
        Self(n)
    }
}
impl Drop for Count<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}
pub struct Downloader {
    pub config: Config,
    clients: Arc<Mutex<Clients>>,
    network: Arc<Semaphore>,
    files: Arc<Semaphore>,
    hosts: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
    paths: Arc<Mutex<HashMap<PathBuf, Weak<Semaphore>>>>,
    sweeps: Arc<Mutex<Sweeps>>,
    metrics: Arc<Metrics>,
}
#[derive(Debug)]
struct Failure {
    message: String,
    retry: bool,
    after: Duration,
    range: bool,
    /// The disk or the user's quota is full.
    full: bool,
    /// A transient failure before any body arrived: its first retry need not back off.
    prompt: bool,
}
impl Failure {
    fn permanent(message: impl ToString) -> Self {
        Self {
            message: message.to_string(),
            retry: false,
            after: Duration::ZERO,
            range: false,
            full: false,
            prompt: false,
        }
    }
    fn transient_prompt(message: impl ToString) -> Self {
        Self {
            retry: true,
            prompt: true,
            ..Self::permanent(message)
        }
    }
    fn range(message: impl ToString) -> Self {
        Self {
            range: true,
            ..Self::permanent(message)
        }
    }
}
impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::{QuotaExceeded, StorageFull};
        Self {
            full: matches!(e.kind(), StorageFull | QuotaExceeded),
            ..Self::permanent(e)
        }
    }
}
impl From<reqwest::Error> for Failure {
    fn from(e: reqwest::Error) -> Self {
        let retry =
            e.is_timeout() || e.is_connect() || e.is_body() || e.is_decode() || e.is_request();
        Self {
            retry,
            // A timeout is a hung or slow peer and keeps its exponential backoff; an immediate
            // transport drop before a response is worth retrying right away.
            prompt: retry && !e.is_timeout(),
            ..Self::permanent(e.without_url())
        }
    }
}
struct Connection<'a> {
    response: Response,
    _global: OwnedSemaphorePermit,
    _host: OwnedSemaphorePermit,
    _count: Count<'a>,
}
/// One artifact's file slot. It can be released while that artifact waits between retries and
/// reacquired before the next attempt, so a flaky file does not block other files.
struct SlotGate {
    semaphore: Arc<Semaphore>,
    metrics: Arc<Metrics>,
    /// Serializes acquire/release so concurrent segment workers share one permit.
    operation: tokio::sync::Mutex<()>,
    permit: Mutex<Option<OwnedSemaphorePermit>>,
}
impl SlotGate {
    fn new(semaphore: Arc<Semaphore>, metrics: Arc<Metrics>) -> Self {
        Self {
            semaphore,
            metrics,
            operation: tokio::sync::Mutex::new(()),
            permit: Mutex::new(None),
        }
    }
    async fn acquire(&self, cancel: &AtomicBool) -> Result<(), Failure> {
        let _operation = self.operation.lock().await;
        if self
            .permit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Ok(());
        }
        let permit = cancellable(cancel, self.semaphore.clone().acquire_owned())
            .await?
            .unwrap();
        *self.permit.lock().unwrap_or_else(|e| e.into_inner()) = Some(permit);
        self.metrics.counters.active.fetch_add(1, Relaxed);
        Ok(())
    }
    async fn release(&self) {
        let _operation = self.operation.lock().await;
        self.release_held();
    }
    fn release_held(&self) {
        let mut permit = self.permit.lock().unwrap_or_else(|e| e.into_inner());
        let held = permit.take();
        if held.is_some() {
            self.metrics.counters.active.fetch_sub(1, Relaxed);
        }
        drop(held);
    }
}
impl Drop for SlotGate {
    fn drop(&mut self) {
        let permit = self.permit.get_mut().unwrap_or_else(|e| e.into_inner());
        let held = permit.take();
        if held.is_some() {
            self.metrics.counters.active.fetch_sub(1, Relaxed);
        }
        drop(held);
    }
}
impl Downloader {
    pub fn new(mut config: Config) -> Result<Self, String> {
        config.files = config.files.clamp(1, 1024);
        config.connections = config.connections.clamp(1, 1024);
        config.per_host = config.per_host.clamp(1, 1024);
        config.segments = config.segments.clamp(1, MAX_SEGMENTS);
        config.minimum_segment = config.minimum_segment.max(1);
        config.buffer = config.buffer.clamp(64 << 10, 256 << 10);
        let direct = build_client(&config, None, None).map_err(|e| e.message)?;
        Ok(Self {
            network: Arc::new(Semaphore::new(config.connections)),
            files: Arc::new(Semaphore::new(config.files)),
            config,
            clients: Arc::new(Mutex::new(Clients {
                direct,
                proxy: None,
            })),
            hosts: Arc::new(Mutex::new(HashMap::new())),
            paths: Arc::new(Mutex::new(HashMap::new())),
            sweeps: Arc::new(Mutex::new(HashMap::new())),
            metrics: Arc::new(Metrics {
                counters: Counters::default(),
                started: Instant::now(),
            }),
        })
    }
    pub fn progress(&self) -> Progress {
        progress_of(&self.metrics)
    }
    /// A job owns its metrics; all jobs still share the HTTP pool and resource budgets.
    pub fn session(&self) -> Self {
        let metrics = Arc::new(Metrics {
            counters: Counters::default(),
            started: Instant::now(),
        });
        *VISIBLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&metrics));
        self.with_metrics(metrics)
    }
    fn with_metrics(&self, metrics: Arc<Metrics>) -> Self {
        Self {
            config: self.config.clone(),
            clients: self.clients.clone(),
            network: self.network.clone(),
            files: self.files.clone(),
            hosts: self.hosts.clone(),
            paths: self.paths.clone(),
            sweeps: self.sweeps.clone(),
            metrics,
        }
    }
    /// A pool is tied to its route. Changing Settings must never reuse an old proxy tunnel.
    fn client_for_proxy(&self, proxy: Option<String>) -> Result<Client, Failure> {
        let cert_path = crate::proxy::cert_config();

        if proxy.is_none() && cert_path.is_none() {
            return Ok(self
                .clients
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .direct
                .clone());
        }

        // Include the certificate file's mtime and size so replacing the file's contents
        // at the same path invalidates the cached client.
        let cert_meta = cert_path.as_ref().and_then(|p| {
            std::fs::metadata(p)
                .ok()
                .map(|m| (m.modified().ok(), m.len()))
        });
        let key = format!("{:?}|{:?}|{:?}", proxy, cert_path, cert_meta);

        {
            let clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((kept_key, client)) = &clients.proxy {
                if kept_key == &key {
                    return Ok(client.clone());
                }
            }
        }

        let client = build_client(&self.config, proxy.as_deref(), cert_path.as_deref())?;

        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients.proxy = Some((key, client.clone()));

        Ok(client)
    }
    async fn request(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        etag: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Connection<'_>, Failure> {
        let mut url = Url::parse(url).map_err(Failure::permanent)?;
        // The already-parsed URL answers both questions `secure_url` would re-parse for: https is
        // secure anywhere, http only on a loopback host (as parsed and normalised by `Url`).
        // Anything else keeps the original check on the serialised URL.
        let secure = match url.scheme() {
            "https" => true,
            "http" => loopback_host(url.host_str()),
            _ => crate::proxy::secure_url(url.as_str()),
        };
        if !secure {
            return Err(Failure::permanent(tr("Initial URL must use HTTPS")));
        }
        for _ in 0..=10 {
            let host = url
                .host_str()
                .ok_or_else(|| Failure::permanent("URL has no host"))?;
            let budget = {
                let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                // Borrowed lookup first: the common case (host already known) allocates nothing.
                match hosts.get(host) {
                    Some(budget) => budget.clone(),
                    None => {
                        let budget = Arc::new(Semaphore::new(self.config.per_host));
                        hosts.insert(host.to_owned(), budget.clone());
                        budget
                    }
                }
            };
            let host = cancellable(cancel, budget.acquire_owned()).await?.unwrap();
            let global = cancellable(cancel, self.network.clone().acquire_owned())
                .await?
                .unwrap();
            let count = Count::new(&self.metrics.counters.connections);
            // A loopback host is reached directly whatever the proxy setting (`spec_for`'s
            // `direct` check on the same parsed host), so it needs no re-parse or env reads.
            let client = if loopback_host(url.host_str()) {
                self.client_for_proxy(None)?
            } else {
                self.client_for_proxy(crate::proxy::spec_for(url.as_str()).map(proxy_address))?
            };
            let mut request = client
                .get(url.clone())
                .header(header::ACCEPT_ENCODING, "identity");
            if let Some((start, end)) = range {
                request = request.header(header::RANGE, format!("bytes={start}-{end}"));
            }
            if let Some(etag) = etag {
                request = request.header(header::IF_RANGE, etag);
            }
            let response = cancellable(cancel, request.send()).await??;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|s| s.to_str().ok())
                    .ok_or_else(|| Failure::permanent("Redirect has no Location"))?;
                url = redirect_target(&url, location)?;
                continue;
            }
            if !response.status().is_success() {
                let status = response.status();
                let after = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|s| s.to_str().ok())
                    .map(|s| retry_after(s, SystemTime::now()))
                    .unwrap_or_default();
                let retry = status == StatusCode::TOO_MANY_REQUESTS
                    || status == StatusCode::REQUEST_TIMEOUT
                    || status.is_server_error();
                return Err(Failure {
                    message: format!("{url} answered {status}"),
                    retry,
                    // A 429 without Retry-After is a rate limit and keeps its backoff; an early
                    // server error can be retried promptly once.
                    prompt: retry
                        && status != StatusCode::TOO_MANY_REQUESTS
                        && (status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT),
                    after,
                    range: range.is_some()
                        && (status == StatusCode::RANGE_NOT_SATISFIABLE
                            || status == StatusCode::BAD_REQUEST),
                    full: false,
                });
            }
            return Ok(Connection {
                response,
                _global: global,
                _host: host,
                _count: count,
            });
        }
        Err(Failure::permanent("Too many redirects"))
    }
    async fn pause(
        &self,
        attempt: u32,
        after: Duration,
        prompt: bool,
        cancel: &AtomicBool,
        slot: Option<&SlotGate>,
    ) -> Result<(), Failure> {
        self.metrics.counters.retried.fetch_add(1, Relaxed);
        let mut random = [0; 8];
        let _ = getrandom::fill(&mut random);
        let random = u64::from_ne_bytes(random);
        let jitter = random % 251;
        let backoff = Duration::from_millis(
            (250u64.saturating_mul(1u64 << attempt.min(7)) + jitter).min(30_000),
        );
        let delay = if after > Duration::ZERO {
            after.min(MAX_RETRY_AFTER).max(backoff)
        } else if attempt == 0 && prompt {
            Duration::from_millis(random % (PROMPT_RETRY_JITTER_MS + 1))
        } else {
            backoff
        };
        if let Some(slot) = slot {
            slot.release().await;
        }
        cancellable(cancel, tokio::time::sleep(delay)).await?;
        if let Some(slot) = slot {
            slot.acquire(cancel).await?;
        }
        Ok(())
    }
    /// A failed stream retains only bytes flushed to disk. Reusing them requires a strong ETag.
    ///
    /// When streaming sequentially from byte 0 (`PieceTarget::Single` without an initial resume
    /// offset), computes the SHA-1 digest while writing chunks (resetting on any full restart) and
    /// returns `Ok(Some((bytes_written, hex_sha1)))` so the caller can verify without a read-back.
    async fn piece(
        &self,
        artifact: &Artifact,
        partial: &PartialPaths,
        lease: &Lease,
        target: PieceTarget<'_>,
        cancel: &AtomicBool,
        slot: Option<&SlotGate>,
    ) -> Result<Option<(u64, String)>, Failure> {
        let (bounds, mut validator, mut copied, save_single_meta) = match target {
            PieceTarget::Single {
                validator,
                initial_copied,
            } => (None, validator.map(str::to_owned), initial_copied, true),
            PieceTarget::Segment {
                start,
                end,
                total,
                validator,
            } => (
                Some((start, end, total)),
                validator.map(str::to_owned),
                0,
                false,
            ),
        };
        let mut meta_saved = validator.is_some() && copied > 0;
        let (start, end, total) = bounds.unwrap_or((
            0,
            artifact.size.unwrap_or(0).saturating_sub(1),
            artifact.size.unwrap_or(0),
        ));
        for attempt in 0..=self.config.retries {
            if attempt > 0 && (validator.is_none() || total == 0) {
                copied = 0;
            }
            if copied > 0 && total > 0 && copied == end - start + 1 {
                return Ok(None);
            }
            let ranged = bounds.is_some() || (copied > 0 && validator.is_some() && total > 0);
            let result = async {
                let mut connection = self
                    .request(
                        &artifact.url,
                        ranged.then_some((start + copied, end)),
                        validator.as_deref(),
                        cancel,
                    )
                    .await?;
                let response = &mut connection.response;
                if ranged {
                    let expected = format!("bytes {}-{end}/{total}", start + copied);
                    if response.status() != StatusCode::PARTIAL_CONTENT
                        || response
                            .headers()
                            .get(header::CONTENT_RANGE)
                            .and_then(|v| v.to_str().ok())
                            != Some(expected.as_str())
                    {
                        return Err(Failure::range(
                            "Server ignored or changed the requested byte range",
                        ));
                    }
                } else if response.status() != StatusCode::OK {
                    return Err(Failure::range("Unexpected partial response"));
                }
                let tag = strong_etag(response);
                if validator.as_ref().is_some_and(|v| tag.as_ref() != Some(v)) {
                    return Err(Failure::range("Resource changed during transfer"));
                }
                if validator.is_none() {
                    validator = tag;
                }
                let expected = if ranged {
                    Some(end - start + 1 - copied)
                } else {
                    artifact.size.or(response.content_length())
                };
                if expected
                    .zip(response.content_length())
                    .is_some_and(|(a, b)| a != b)
                {
                    return Err(Failure::range("Inconsistent Content-Length"));
                }
                let meta_to_save = if save_single_meta && !meta_saved {
                    validator.as_ref().map(|etag| PartialMeta {
                        sha1: artifact.sha1.to_ascii_lowercase(),
                        size: artifact.size,
                        etag: Some(etag.clone()),
                        chunk: None,
                        completed: Vec::new(),
                    })
                } else {
                    None
                };
                meta_saved = meta_to_save.is_some() || meta_saved;
                // Open, the meta write and the seek are three sequential steps on the same two
                // paths before the first byte: one blocking task instead of three dispatches.
                let data_path = partial.data.clone();
                let meta_path = partial.meta.clone();
                let truncate = !ranged;
                let seek_to = start + copied;
                let file = lease
                    .mutate(move || {
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .write(true)
                            .truncate(truncate)
                            .open(&data_path)?;
                        if let Some(meta) = &meta_to_save {
                            if let Ok(bytes) = serde_json::to_vec(meta) {
                                let _ = std::fs::write(&meta_path, bytes);
                            }
                        }
                        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(seek_to))?;
                        Ok(file)
                    })
                    .await?;
                // A stream that will only ever carry `expected` bytes needs no larger buffer than
                // that (still at least 1 KiB, still capped by the configured per-stream buffer):
                // most files are far smaller than the buffer, and its allocation is per file.
                let capacity = expected.map_or(self.config.buffer, |n| {
                    (n as usize).clamp(1024, self.config.buffer)
                });
                let mut writer = PieceWriter {
                    file: Some(file),
                    buffer: Vec::with_capacity(capacity),
                };
                let mut hasher = (!ranged).then(Sha1::new);
                let mut received = 0;
                // Cancel network waits, not a flush that owns the file and buffer.
                let stop = cancelled(cancel);
                tokio::pin!(stop);
                let body = async {
                    loop {
                        let chunk = tokio::select! {
                            biased;
                            _ = &mut stop => return Err(Failure::permanent(CANCELLED)),
                            chunk = response.chunk() => chunk?,
                        };
                        let Some(chunk) = chunk else { break };
                        if expected.is_some_and(|n| received + chunk.len() as u64 > n) {
                            return Err(Failure::range("Response exceeds expected length"));
                        }
                        #[cfg(test)]
                        {
                            let room = *self.metrics.counters.disk_room.lock().unwrap();
                            if let Some(room) = room.filter(|&r| received + chunk.len() as u64 > r)
                            {
                                writer
                                    .write(lease, &chunk[..(room - received) as usize])
                                    .await?;
                                return Err(
                                    std::io::Error::from(std::io::ErrorKind::StorageFull).into()
                                );
                            }
                        }
                        writer.write(lease, &chunk).await?;
                        if let Some(hash) = &mut hasher {
                            hash.update(&chunk);
                        }
                        received += chunk.len() as u64;
                        self.metrics
                            .counters
                            .bytes
                            .fetch_add(chunk.len() as u64, Relaxed);
                    }
                    if expected.is_some_and(|n| received != n) {
                        return Err(Failure::transient_prompt("Truncated response"));
                    }
                    Ok(())
                };
                let body = body.await;
                writer.flush(lease).await?;
                copied += received;
                body?;
                Ok(hasher.map(|h| (received, format!("{:x}", h.finalize()))))
            }
            .await;
            match result {
                Ok(digest) => return Ok(digest),
                Err(e) if e.retry && attempt < self.config.retries => {
                    self.pause(attempt, e.after, e.prompt, cancel, slot).await?;
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
    async fn transfer(
        &self,
        artifact: &Artifact,
        partial: &PartialPaths,
        lease: &Lease,
        cancel: &AtomicBool,
        mut saved_meta: Option<PartialMeta>,
        slot: Option<&SlotGate>,
    ) -> Result<Option<(u64, String)>, Failure> {
        if let Some(size) = artifact.size.filter(|&size| {
            size >= self.config.threshold
                && size > self.config.minimum_segment
                && self.config.segments > 1
        }) {
            let mut attempt = 0;
            let probe = loop {
                match self
                    .request(&artifact.url, Some((0, 0)), None, cancel)
                    .await
                {
                    Err(e) if e.retry && attempt < self.config.retries => {
                        self.pause(attempt, e.after, e.prompt, cancel, slot).await?;
                        attempt += 1;
                    }
                    result => break result,
                }
            };
            if let Ok(mut probe) = probe {
                let expected = format!("bytes 0-0/{size}");
                if probe.response.status() == StatusCode::PARTIAL_CONTENT
                    && probe
                        .response
                        .headers()
                        .get(header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        == Some(expected.as_str())
                {
                    let validator = strong_etag(&probe.response);
                    let first = cancellable(cancel, probe.response.chunk()).await?;
                    let valid = first.is_ok_and(|c| c.is_some_and(|c| c.len() == 1))
                        && cancellable(cancel, probe.response.chunk())
                            .await?
                            .is_ok_and(|c| c.is_none());
                    drop(probe);
                    if valid {
                        let existing_len = fs::metadata(&partial.data).await.map(|m| m.len()).ok();
                        // Bytes one stream left behind are resumed below, not truncated here.
                        let single_part = saved_meta.as_ref().is_some_and(|m| {
                            m.chunk.is_none() && validator.is_some() && m.etag == validator
                        }) && existing_len
                            .is_some_and(|len| len > 0 && len <= size);
                        // Segments are written into a file that already has its whole length.
                        if !single_part {
                            let resumed = saved_meta.take().filter(|m| {
                                m.chunk.is_some_and(|c| {
                                    c > 0 && size.div_ceil(c) <= u64::from(u64::BITS)
                                }) && validator.is_some()
                                    && m.etag == validator
                                    && existing_len == Some(size)
                            });
                            let meta = match resumed {
                                Some(meta) => Some(meta),
                                None => {
                                    let chunk = self.config.minimum_segment.max(size.div_ceil(
                                        (self.config.segments * PIECES_PER_SEGMENT) as u64,
                                    ));
                                    let meta = PartialMeta {
                                        sha1: artifact.sha1.to_ascii_lowercase(),
                                        size: Some(size),
                                        etag: validator,
                                        chunk: Some(chunk),
                                        completed: Vec::new(),
                                    };
                                    self.preallocate(partial, lease, size, meta).await?
                                }
                            };
                            if let Some(meta) = meta {
                                match self
                                    .segments(artifact, partial, lease, cancel, meta, slot)
                                    .await
                                {
                                    Ok(()) => return Ok(None),
                                    Err(e) if e.range => lease.drain().await,
                                    Err(e) => return Err(e),
                                }
                            }
                        }
                    }
                }
            } else if let Err(e) = probe {
                if !e.range {
                    return Err(e);
                }
            }
        }
        if let (Some(meta), Some(total)) = (
            saved_meta
                .as_ref()
                .filter(|m| m.chunk.is_none() && m.etag.is_some()),
            artifact.size.filter(|&s| s > 0),
        ) {
            let disk_len = fs::metadata(&partial.data)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            if disk_len == total {
                return Ok(None);
            }
            if disk_len > 0 && disk_len < total {
                match self
                    .piece(
                        artifact,
                        partial,
                        lease,
                        PieceTarget::Single {
                            validator: meta.etag.as_deref(),
                            initial_copied: disk_len,
                        },
                        cancel,
                        slot,
                    )
                    .await
                {
                    Ok(_) => return Ok(None),
                    Err(e) if e.range => {
                        partial.remove(lease).await?;
                        return self
                            .piece(
                                artifact,
                                partial,
                                lease,
                                PieceTarget::Single {
                                    validator: None,
                                    initial_copied: 0,
                                },
                                cancel,
                                slot,
                            )
                            .await;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        let path = partial.meta.clone();
        lease
            .mutate(move || {
                let _ = std::fs::remove_file(path);
                Ok(())
            })
            .await?;
        match self
            .piece(
                artifact,
                partial,
                lease,
                PieceTarget::Single {
                    validator: None,
                    initial_copied: 0,
                },
                cancel,
                slot,
            )
            .await
        {
            Err(e) if e.range => {
                partial.remove(lease).await?;
                self.piece(
                    artifact,
                    partial,
                    lease,
                    PieceTarget::Single {
                        validator: None,
                        initial_copied: 0,
                    },
                    cancel,
                    slot,
                )
                .await
            }
            result => result,
        }
    }
    async fn segments(
        &self,
        artifact: &Artifact,
        partial: &PartialPaths,
        lease: &Lease,
        cancel: &AtomicBool,
        meta: PartialMeta,
        slot: Option<&SlotGate>,
    ) -> Result<(), Failure> {
        // At most 16 streams × 4 pieces. The persisted format remains sorted indices.
        const { assert!(MAX_SEGMENTS * PIECES_PER_SEGMENT <= u64::BITS as usize) };
        let size = meta.size.unwrap();
        let chunk = meta.chunk.unwrap();
        let count = size.div_ceil(chunk);
        let done = meta
            .completed
            .iter()
            .filter(|&&i| i < count)
            .fold(0u64, |bits, &i| bits | (1u64 << i));
        let validator = meta.etag.clone();
        let remaining = (0..count).filter(|&i| done & (1u64 << i) == 0);
        let mut work = stream::iter(remaining.map(|i| {
            let validator = validator.as_deref();
            async move {
                self.piece(
                    artifact,
                    partial,
                    lease,
                    PieceTarget::Segment {
                        start: i * chunk,
                        end: (i * chunk).saturating_add(chunk).min(size) - 1,
                        total: size,
                        validator,
                    },
                    cancel,
                    slot,
                )
                .await?;
                Ok::<_, Failure>(i)
            }
        }))
        .buffer_unordered(self.config.segments);
        if validator.is_none() {
            while let Some(result) = work.next().await {
                result?;
            }
            return Ok(());
        }
        // Only flushed pieces reach the channel. Updates during a write coalesce
        // into one snapshot, and closing the sender drains the last snapshot.
        let (tx, rx) = watch::channel(done);
        let collect = async move {
            while let Some(result) = work.next().await {
                let i = result?;
                tx.send_modify(|bits| *bits |= 1u64 << i);
            }
            Ok::<_, Failure>(())
        };
        let checkpoints = self.checkpoint(lease, &partial.meta, meta, count, rx);
        let (result, persisted) = tokio::join!(collect, checkpoints);
        persisted?;
        result
    }

    async fn checkpoint(
        &self,
        lease: &Lease,
        path: &Path,
        mut meta: PartialMeta,
        count: u64,
        mut rx: watch::Receiver<u64>,
    ) -> Result<(), Failure> {
        while rx.changed().await.is_ok() {
            let bits = *rx.borrow_and_update();
            let path = path.to_owned();
            #[cfg(test)]
            let gate = self.metrics.counters.checkpoint_gate.lock().unwrap().take();
            meta = lease
                .mutate(move || {
                    #[cfg(test)]
                    if let Some(gate) = gate {
                        gate.pause();
                    }
                    meta.completed.clear();
                    meta.completed
                        .extend((0..count).filter(|&i| bits & (1u64 << i) != 0));
                    save_meta(&path, &meta);
                    Ok(meta)
                })
                .await?;
        }
        Ok(())
    }
    /// None where the file system can't preallocate (fall back to one stream).
    async fn preallocate(
        &self,
        partial: &PartialPaths,
        lease: &Lease,
        size: u64,
        meta: PartialMeta,
    ) -> Result<Option<PartialMeta>, Failure> {
        let data = partial.data.clone();
        let path = partial.meta.clone();
        #[cfg(test)]
        let refused = *self.metrics.counters.set_len_error.lock().unwrap();
        #[cfg(not(test))]
        let refused = None::<std::io::ErrorKind>;
        lease
            .mutate(move || {
                let _ = std::fs::remove_file(&path);
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(data)?;
                let sized = match refused {
                    Some(kind) => Err(kind.into()),
                    None => file.set_len(size),
                };
                match sized {
                    Ok(()) => {
                        if meta.etag.is_some() {
                            save_meta(&path, &meta);
                        }
                        Ok(Some(meta))
                    }
                    // EOPNOTSUPP and ENOSYS are `Unsupported`, EINVAL `InvalidInput`.
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
                        ) =>
                    {
                        Ok(None)
                    }
                    Err(e) => Err(e.into()),
                }
            })
            .await
    }
    pub async fn download(&self, artifact: &Artifact, cancel: &AtomicBool) -> Result<(), String> {
        self.register(std::slice::from_ref(artifact));
        self.one(artifact, cancel).await
    }
    fn register(&self, artifacts: &[Artifact]) {
        self.metrics
            .counters
            .submitted
            .fetch_add(artifacts.len() as u64, Relaxed);
        self.metrics.counters.total.fetch_add(
            artifacts.iter().filter_map(|a| a.size).sum::<u64>(),
            Relaxed,
        );
    }
    async fn one(&self, artifact: &Artifact, cancel: &AtomicBool) -> Result<(), String> {
        let start = Instant::now();
        let result = async {
            if artifact.sha1.len() != 40 || !artifact.sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Failure::permanent("Artifact requires a 40-character SHA-1"));
            }
            let lock = {
                let mut paths = self.paths.lock().unwrap_or_else(|e| e.into_inner());
                match paths.get(&artifact.path).and_then(Weak::upgrade) {
                    Some(lock) => lock,
                    None => {
                        let lock = Arc::new(Semaphore::new(1));
                        paths.insert(artifact.path.clone(), Arc::downgrade(&lock));
                        lock
                    }
                }
            };
            let permit = cancellable(cancel, lock.acquire_owned()).await?.unwrap();
            let lease = Lease(Arc::new(RwLock::new(permit)));
            // A retry must reacquire its slot without competing with a waiter for this path.
            let slot = SlotGate::new(self.files.clone(), self.metrics.clone());
            slot.acquire(cancel).await?;
            let parent = artifact
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            cancellable(cancel, self.sweep(parent)).await?;
            let partial = PartialPaths::for_artifact(parent, artifact);
            // The pre-transfer checks — is the destination already the right file, is there a
            // resumable partial, does the parent directory exist — are sequential reads of three
            // known paths: one blocking task instead of three-plus dispatches, in the same order
            // and with the same outcomes (an already-valid destination still skips everything).
            let dest = artifact.path.clone();
            let meta_path = partial.meta.clone();
            let parent_path = parent.to_path_buf();
            let sha1 = artifact.sha1.clone();
            let expected_size = artifact.size;
            let buffer = self.config.buffer;
            // Dropping the `JoinHandle` in `cancellable` would detach the blocking task, which
            // then hashed on to the end of the file nobody wants any more. The guard signals the
            // stop flag when this future goes away (cancelled or otherwise finished), and the
            // hash loop checks it between reads, so a cancelled validation actually stops.
            let stop = Arc::new(AtomicBool::new(false));
            let _stop_on_drop = StopOnDrop(stop.clone());
            let (already_valid, saved_meta, parent_is_dir) = cancellable(
                cancel,
                tokio::task::spawn_blocking(move || -> Result<_, Failure> {
                    let already_valid = valid_sync(&sha1, expected_size, &dest, buffer, &stop)?;
                    let (saved_meta, parent_is_dir) = if already_valid {
                        (None, false)
                    } else {
                        (
                            std::fs::read(&meta_path)
                                .ok()
                                .and_then(|bytes| parse_meta(&bytes, &sha1, expected_size)),
                            std::fs::metadata(&parent_path).is_ok_and(|m| m.is_dir()),
                        )
                    };
                    Ok((already_valid, saved_meta, parent_is_dir))
                }),
            )
            .await?
            .map_err(|e| Failure::permanent(e.to_string()))??;
            if already_valid {
                return Ok(());
            }
            // Anything but an existing directory (missing, deleted since, not a directory) takes
            // the original create path, errors included.
            if !parent_is_dir {
                let parent = parent.to_owned();
                lease
                    .mutate(move || Ok(std::fs::create_dir_all(parent)?))
                    .await?;
            }
            let streaming = self
                .transfer(artifact, &partial, &lease, cancel, saved_meta, Some(&slot))
                .await?;
            let verified = match streaming {
                Some((size, digest)) => {
                    artifact.size.is_none_or(|expected| size == expected)
                        && digest.eq_ignore_ascii_case(&artifact.sha1)
                }
                None => {
                    #[cfg(test)]
                    self.metrics.counters.readbacks.fetch_add(1, Relaxed);
                    cancellable(cancel, valid(artifact, &partial.data, self.config.buffer))
                        .await??
                }
            };
            if !verified {
                partial.remove(&lease).await?;
                return Err(Failure::permanent(
                    "Downloaded size or SHA-1 does not match the manifest",
                ));
            }
            if cancel.load(Relaxed) {
                return Err(Failure::permanent(CANCELLED));
            }
            // Commit point: after this final cancellation check, publication and cleanup
            // run together under the lease even if a sibling drops this future.
            let PartialPaths {
                data: partial_data,
                meta: partial_meta,
            } = partial;
            let dest = artifact.path.clone();
            lease
                .mutate(move || {
                    std::fs::rename(&partial_data, &dest)?;
                    let _ = std::fs::remove_file(&partial_meta);
                    Ok(())
                })
                .await?;
            Ok(())
        }
        .await;
        self.metrics.counters.file_micros.store(
            start.elapsed().as_micros().min(u64::MAX as u128) as u64,
            Relaxed,
        );
        {
            let mut paths = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            if paths
                .get(&artifact.path)
                .is_some_and(|p| p.strong_count() == 0)
            {
                paths.remove(&artifact.path);
            }
        }
        match result {
            Ok(()) => {
                self.metrics.counters.completed.fetch_add(1, Relaxed);
                self.metrics
                    .counters
                    .verified
                    .fetch_add(artifact.size.unwrap_or(0), Relaxed);
                Ok(())
            }
            Err(e) => {
                self.metrics.counters.failed.fetch_add(1, Relaxed);
                Err(if e.message == CANCELLED {
                    e.message
                } else if let Some(size) = artifact.size.filter(|_| e.full) {
                    format!(
                        "{} ({}: {})",
                        trf(
                            "Not enough disk space in {folder}: {size} MB more is needed. Free some space and try again.",
                            &[
                                (
                                    "folder",
                                    &artifact.path.parent().unwrap_or(Path::new(".")).display().to_string(),
                                ),
                                (
                                    "size",
                                    &still_needed(artifact, size).div_ceil(1 << 20).to_string(),
                                ),
                            ],
                        ),
                        artifact.url,
                        e.message,
                    )
                } else {
                    format!(
                        "{}: {} (after {:.2}s)",
                        artifact.url,
                        e.message,
                        start.elapsed().as_secs_f64()
                    )
                })
            }
        }
    }
    pub async fn batch(
        &self,
        artifacts: &[Artifact],
        cancel: &AtomicBool,
        log: &dyn Fn(String),
    ) -> Result<(), String> {
        self.report(self.batch_policy(artifacts, cancel, true), log)
            .await
    }
    pub async fn install(
        &self,
        required: &[Artifact],
        optional: &[Artifact],
        cancel: &AtomicBool,
        log: &dyn Fn(String),
    ) -> Result<Result<(), String>, String> {
        self.report(
            async {
                let (_, optional) =
                    tokio::try_join!(self.batch_policy(required, cancel, true), async {
                        Ok::<_, String>(self.batch_policy(optional, cancel, false).await)
                    })?;
                Ok(optional)
            },
            log,
        )
        .await
    }
    async fn report<F: std::future::Future>(&self, future: F, log: &dyn Fn(String)) -> F::Output {
        tokio::pin!(future);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.tick().await;
        loop {
            tokio::select! {result=&mut future=>return result,_=tick.tick()=>{let p=self.progress();log(format!("{} files complete, {} active, {} pending; {:.2} MiB/s; {}/{} bytes",p.completed,p.active,p.pending,p.mib_per_second,p.verified_bytes,p.total_bytes));}}
        }
    }
    async fn batch_policy(
        &self,
        artifacts: &[Artifact],
        cancel: &AtomicBool,
        fail_fast: bool,
    ) -> Result<(), String> {
        self.register(artifacts);
        let mut first = None;
        let mut pending = BatchPending {
            metrics: self.metrics.clone(),
            remaining: artifacts.len() as u64,
        };
        // Every artifact waits for its file slot inside `one`, which releases the slot while a
        // retry pauses; bounding this stream by `files` again would let retrying files block
        // queued ones even while the slot is free.
        let work = stream::iter(artifacts.iter().map(|a| self.one(a, cancel)))
            .buffer_unordered(artifacts.len().max(1));
        tokio::pin!(work);
        while let Some(result) = work.next().await {
            pending.remaining -= 1;
            if let Err(e) = result {
                if fail_fast {
                    return Err(e);
                }
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }
    async fn sweep(&self, parent: &Path) {
        let once = self
            .sweeps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(parent.to_owned())
            .or_insert_with_key(|parent| {
                // A cancelled first waiter must not restart a sweep still deleting files.
                let parent = parent.clone();
                async move {
                    let _ = tokio::task::spawn_blocking(move || sweep_partials(&parent)).await;
                }
                .boxed()
                .shared()
            })
            .clone();
        once.await;
    }
    /// Metadata is small and must be parsed before dependent work can be queued.
    pub async fn metadata(&self, url: &str, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        let started = Instant::now();
        let operation = async {
            for attempt in 0..=self.config.retries {
                let result = async {
                    let mut connection = self.request(url, None, None, cancel).await?;
                    if connection.response.status() != StatusCode::OK {
                        return Err(Failure::permanent("Unexpected partial metadata response"));
                    }
                    // A known Content-Length reserves the body in one exact allocation instead
                    // of doubling growth (realloc copies plus a retained capacity overshoot of
                    // up to a body-length); capped by the limit below so a lying header cannot
                    // preallocate past it.
                    let mut body = Vec::with_capacity(
                        connection
                            .response
                            .content_length()
                            .map_or(0, |n| (n.min(16 << 20)) as usize),
                    );
                    while let Some(chunk) =
                        cancellable(cancel, connection.response.chunk()).await??
                    {
                        if body.len() + chunk.len() > 16 << 20 {
                            return Err(Failure::permanent("Metadata exceeds 16 MiB"));
                        }
                        self.metrics
                            .counters
                            .bytes
                            .fetch_add(chunk.len() as u64, Relaxed);
                        body.extend_from_slice(&chunk);
                    }
                    Ok(body)
                }
                .await;
                match result {
                    Ok(body) => return Ok(body),
                    Err(e) if e.retry && attempt < self.config.retries => {
                        // Bound automatic metadata retries so a black-holed host cannot stretch
                        // the default retries into minutes; explicit Retry-After stays honored.
                        if e.after.is_zero() && started.elapsed() >= METADATA_RETRY_WALL {
                            return Err(e.message);
                        }
                        if let Err(cancel_err) =
                            self.pause(attempt, e.after, e.prompt, cancel, None).await
                        {
                            return Err(cancel_err.message);
                        }
                    }
                    Err(e) => return Err(e.message),
                }
            }
            unreachable!()
        };
        tokio::select! {biased; _=cancelled(cancel)=>Err(CANCELLED.into()),result=operation=>result}
    }
}
fn redirect_target(url: &Url, location: &str) -> Result<Url, Failure> {
    let target = url.join(location).map_err(Failure::permanent)?;
    if target.scheme() != "https" {
        return Err(Failure::permanent(tr("Redirect target must use HTTPS")));
    }
    Ok(target)
}
fn retry_after(value: &str, now: SystemTime) -> Duration {
    value
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            httpdate::parse_http_date(value)
                .ok()
                .map(|date| date.duration_since(now).unwrap_or_default())
        })
        .unwrap_or_default()
        .min(MAX_RETRY_AFTER)
}
enum PieceTarget<'a> {
    Single {
        validator: Option<&'a str>,
        initial_copied: u64,
    },
    Segment {
        start: u64,
        end: u64,
        total: u64,
        validator: Option<&'a str>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PartialMeta {
    sha1: String,
    size: Option<u64>,
    etag: Option<String>,
    /// Present when the partial file is pre-sized for segmented transfers.
    chunk: Option<u64>,
    /// Sorted indices of segments completely written and flushed to the partial file.
    #[serde(default)]
    completed: Vec<u64>,
}
/// Blocking jobs keep the same destination permit even if their waiter disappears.
/// Shared guards let disjoint ranges write in parallel; an exclusive guard fences
/// any abandoned jobs before reusing the partial for a single-stream fallback.
struct Lease(Arc<RwLock<OwnedSemaphorePermit>>);
impl Lease {
    async fn mutate<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let guard = self.0.clone().read_owned().await;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            job()
        })
        .await
        .map_err(Failure::permanent)?
    }

    async fn drain(&self) {
        drop(self.0.write().await);
    }
}

/// Tokio's File can detach an in-flight write on drop. Move the file and its
/// reusable buffer into a leased job instead, including on the last short write.
struct PieceWriter {
    file: Option<std::fs::File>,
    buffer: Vec<u8>,
}
impl PieceWriter {
    async fn write(&mut self, lease: &Lease, mut bytes: &[u8]) -> Result<(), Failure> {
        while !bytes.is_empty() {
            let room = self.buffer.capacity() - self.buffer.len();
            if room == 0 {
                self.flush(lease).await?;
                continue;
            }
            let (prefix, rest) = bytes.split_at(room.min(bytes.len()));
            self.buffer.extend_from_slice(prefix);
            bytes = rest;
        }
        Ok(())
    }

    async fn flush(&mut self, lease: &Lease) -> Result<(), Failure> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let mut file = self.file.take().unwrap();
        let mut buffer = std::mem::take(&mut self.buffer);
        let (file, buffer) = lease
            .mutate(move || {
                std::io::Write::write_all(&mut file, &buffer)?;
                buffer.clear();
                Ok((file, buffer))
            })
            .await?;
        self.file = Some(file);
        self.buffer = buffer;
        Ok(())
    }
}

struct PartialPaths {
    data: PathBuf,
    meta: PathBuf,
}
impl PartialPaths {
    fn for_artifact(parent: &Path, artifact: &Artifact) -> Self {
        let key = partial_key(artifact);
        Self {
            data: parent.join(format!("{PARTIAL_PREFIX}{key}{PARTIAL_DATA_SUFFIX}")),
            meta: parent.join(format!("{PARTIAL_PREFIX}{key}{PARTIAL_META_SUFFIX}")),
        }
    }
    async fn remove(&self, lease: &Lease) -> Result<(), Failure> {
        let data = self.data.clone();
        let meta = self.meta.clone();
        lease
            .mutate(move || {
                let _ = std::fs::remove_file(data);
                let _ = std::fs::remove_file(meta);
                Ok(())
            })
            .await
    }
}
fn partial_key(artifact: &Artifact) -> String {
    let mut hash = Sha1::new();
    if let Some(name) = artifact.path.file_name() {
        hash.update(name.as_encoded_bytes());
    }
    hash.update(b"\0");
    // The manifest SHA-1 lower-cased, hashed a stack-sized piece at a time: no allocation for a
    // string whose lowercase form is thrown away right after.
    let mut lower = [0u8; 64];
    for piece in artifact.sha1.as_bytes().chunks(lower.len()) {
        for (slot, &byte) in lower.iter_mut().zip(piece) {
            *slot = byte.to_ascii_lowercase();
        }
        hash.update(&lower[..piece.len()]);
    }
    hash.update(b"\0");
    if let Some(size) = artifact.size {
        hash.update(size.to_le_bytes());
    }
    let digest = hash.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = [0u8; 32];
    for (index, &byte) in digest[..16].iter().enumerate() {
        encoded[index * 2] = HEX[(byte >> 4) as usize];
        encoded[index * 2 + 1] = HEX[(byte & 0xf) as usize];
    }
    String::from_utf8(encoded.to_vec()).expect("hex digits are ASCII")
}
fn is_strong_etag_value(value: &str) -> bool {
    value.len() >= 2 && value.starts_with('"') && value.ends_with('"')
}
#[cfg(test)]
async fn load_meta(path: &Path, artifact: &Artifact) -> Option<PartialMeta> {
    let bytes = fs::read(path).await.ok()?;
    parse_meta(&bytes, &artifact.sha1, artifact.size)
}
fn parse_meta(bytes: &[u8], sha1: &str, size: Option<u64>) -> Option<PartialMeta> {
    let meta: PartialMeta = serde_json::from_slice(bytes).ok()?;
    if !meta.sha1.eq_ignore_ascii_case(sha1) || meta.size != size {
        return None;
    }
    if meta
        .etag
        .as_deref()
        .is_some_and(|tag| !is_strong_etag_value(tag))
    {
        return None;
    }
    Some(meta)
}
/// Renamed into place under the destination lease so readers only see whole snapshots.
fn save_meta(path: &Path, meta: &PartialMeta) {
    if let Ok(bytes) = serde_json::to_vec(meta) {
        let next = path.with_extension("meta.next");
        if std::fs::write(&next, bytes).is_ok() {
            let _ = std::fs::rename(next, path);
        }
    }
}
fn sweep_partials(parent: &Path) {
    sweep_partials_at(parent, SystemTime::now(), STALE_PARTIAL_AGE);
}
fn sweep_partials_at(parent: &Path, now: SystemTime, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut partials: HashMap<String, (Option<PathBuf>, Option<PathBuf>)> = HashMap::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        // Legacy per-PID partials from older launcher versions.
        if let Some((pid, nonce)) = name
            .strip_prefix(".horizon-download-")
            .and_then(|s| s.strip_suffix(".part"))
            .and_then(|s| s.split_once('-'))
        {
            if let Ok(pid) = pid.parse::<u32>() {
                if pid > 0
                    && !nonce.is_empty()
                    && nonce.len() <= 16
                    && nonce.bytes().all(|b| b.is_ascii_hexdigit())
                    && !crate::backend::process_alive(pid)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            continue;
        }
        // Deterministic resumable partials (.horizon-partial-<32-hex>.{part,meta}).
        if let Some(rest) = name.strip_prefix(PARTIAL_PREFIX) {
            // A meta that `save_meta` staged and never renamed.
            if rest.ends_with(".meta.next") {
                let _ = std::fs::remove_file(entry.path());
            } else if let Some(key) = rest.strip_suffix(PARTIAL_DATA_SUFFIX) {
                if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    partials.entry(key.to_owned()).or_default().0 = Some(entry.path());
                }
            } else if let Some(key) = rest.strip_suffix(PARTIAL_META_SUFFIX) {
                if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    partials.entry(key.to_owned()).or_default().1 = Some(entry.path());
                }
            }
        }
    }
    for (part, meta) in partials.into_values() {
        let keep = match (&part, &meta) {
            (Some(part_path), Some(meta_path)) => {
                partial_is_fresh_and_valid(part_path, meta_path, now, max_age)
            }
            _ => false,
        };
        if !keep {
            if let Some(path) = part {
                let _ = std::fs::remove_file(path);
            }
            if let Some(path) = meta {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}
fn partial_is_fresh_and_valid(
    part_path: &Path,
    meta_path: &Path,
    now: SystemTime,
    max_age: Duration,
) -> bool {
    let (Ok(part_stat), Ok(meta_stat)) =
        (std::fs::metadata(part_path), std::fs::metadata(meta_path))
    else {
        return false;
    };
    let latest_mtime = match (part_stat.modified(), meta_stat.modified()) {
        (Ok(a), Ok(b)) => a.max(b),
        (Ok(t), Err(_)) | (Err(_), Ok(t)) => t,
        (Err(_), Err(_)) => return false,
    };
    if now
        .duration_since(latest_mtime)
        .is_ok_and(|age| age >= max_age)
    {
        return false;
    }
    let Ok(bytes) = std::fs::read(meta_path) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_slice::<PartialMeta>(&bytes) else {
        return false;
    };
    if parsed.sha1.len() != 40 || !parsed.sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    if parsed
        .etag
        .as_deref()
        .is_none_or(|tag| !is_strong_etag_value(tag))
    {
        return false;
    }
    let part_len = part_stat.len();
    if parsed.size.is_some_and(|expected| part_len > expected) {
        return false;
    }
    if parsed.chunk.is_some() && parsed.size.is_some_and(|expected| part_len != expected) {
        return false;
    }
    true
}
fn strong_etag(response: &Response) -> Option<String> {
    response
        .headers()
        .get(header::ETAG)
        .and_then(|s| s.to_str().ok())
        .filter(|s| is_strong_etag_value(s))
        .map(str::to_owned)
}
/// Whether a parsed URL's host is this computer, allocation-free: the host of a parsed `Url` is
/// already normalised (lower-case domain, canonical IP spellings), so the brackets, trailing dot
/// and case that `proxy::loopback`/`net::local` strip from a re-parsed host are handled in place.
fn loopback_host(host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let host = host.trim_matches(['[', ']']).trim_end_matches('.');
    host.eq_ignore_ascii_case("localhost")
        || host.len() >= b".localhost".len()
            && host.as_bytes()[host.len() - b".localhost".len()..]
                .eq_ignore_ascii_case(b".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}
async fn cancellable<T, F>(cancel: &AtomicBool, future: F) -> Result<T, Failure>
where
    F: std::future::Future<Output = T>,
{
    if cancel.load(Relaxed) {
        return Err(Failure::permanent(CANCELLED));
    }
    tokio::select! {
        biased;
        _ = cancelled(cancel) => Err(Failure::permanent(CANCELLED)),
        value = future => Ok(value),
    }
}
async fn cancelled(cancel: &AtomicBool) {
    loop {
        if cancel.load(Relaxed) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
/// Signals its flag on drop: held by the awaiting side of a blocking task, so a cancelled or
/// dropped future tells the (detached) worker to stop at its next check.
struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}
/// Read buffer for hashing a file of `size` bytes: never larger than the file (nor than the
/// configured buffer). A 1 KiB file gets a 1 KiB buffer instead of the full configured one, and
/// concurrent validations hold one such buffer per in-flight file, so the saving multiplies
/// across a batch. A zero-length file reads EOF on the first (empty) read, as before.
fn hash_buffer_len(buffer: usize, size: u64) -> usize {
    buffer.min(usize::try_from(size).unwrap_or(usize::MAX))
}
/// `valid`'s synchronous twin, for the one-blocking-task preflight in `one` (same outcomes:
/// missing file is `false`, other open errors propagate, size then SHA-1 must match).
/// `stop` is checked between reads: once signalled, validation fails as cancelled instead of
/// hashing the rest of a file the caller has already given up on.
fn valid_sync(
    sha1: &str,
    expected_size: Option<u64>,
    path: &Path,
    buffer: usize,
    stop: &AtomicBool,
) -> Result<bool, Failure> {
    use std::io::Read as _;
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let size = file.metadata()?.len();
    if expected_size.is_some_and(|expected| size != expected) {
        return Ok(false);
    }
    let mut hash = Sha1::new();
    let mut buffer = vec![0; hash_buffer_len(buffer, size)];
    loop {
        if stop.load(Relaxed) {
            return Err(Failure::permanent(CANCELLED));
        }
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha1))
}
async fn valid(artifact: &Artifact, path: &Path, buffer: usize) -> Result<bool, Failure> {
    let mut file = match fs::File::open(path).await {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let size = file.metadata().await?.len();
    if artifact.size.is_some_and(|expected| size != expected) {
        return Ok(false);
    }
    let mut hash = Sha1::new();
    let mut buffer = vec![0; hash_buffer_len(buffer, size)];
    loop {
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&artifact.sha1))
}
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
pub fn run<F: std::future::Future>(future: F) -> F::Output {
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("download runtime")
        })
        .block_on(future)
}
static SHARED: OnceLock<Result<Downloader, String>> = OnceLock::new();
pub fn shared() -> Result<&'static Downloader, String> {
    SHARED
        .get_or_init(|| Downloader::new(Config::from_env()))
        .as_ref()
        .map_err(Clone::clone)
}
pub fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    run(shared()?.metadata(url, &AtomicBool::new(false)))
}
pub fn install_metadata(url: &str) -> Result<Vec<u8>, String> {
    install_metadata_with(url, &crate::mojang::CANCEL)
}
pub(crate) fn install_metadata_with(url: &str, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let engine = shared()?;
    let metrics = VISIBLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(Weak::upgrade);
    match metrics {
        Some(metrics) => run(engine.with_metrics(metrics).metadata(url, cancel)),
        None => run(engine.metadata(url, cancel)),
    }
}
/// `spec` as curl spells a proxy, which reqwest and the native builds' Cargo read: SOCKS5 as
/// `socks5h`, the proxy resolving host names (curl takes a bare `socks` for SOCKS4), and an
/// address without a scheme as `http://`.
pub(crate) fn proxy_address(spec: String) -> String {
    match spec.split_once("://") {
        Some(("socks" | "socks5", address)) => format!("socks5h://{address}"),
        Some(_) => spec,
        None => format!("http://{spec}"),
    }
}
struct Clients {
    direct: Client,
    proxy: Option<(String, Client)>,
}
fn build_client(
    config: &Config,
    proxy: Option<&str>,
    cert_path: Option<&str>,
) -> Result<Client, Failure> {
    let mut builder = Client::builder()
        .user_agent(concat!("horizon-launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(config.connect_timeout)
        .read_timeout(config.read_timeout)
        .pool_max_idle_per_host(config.per_host)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();

    // A certificate that has gone missing or bad leaves the default roots, as for the ureq
    // agents (`proxy.rs`); Settings shows what is wrong with it.
    if let Some(bytes) = cert_path.and_then(|path| std::fs::read(path).ok()) {
        for der in crate::proxy::parse_certs(&bytes) {
            if let Ok(cert) = reqwest::Certificate::from_der(&der) {
                builder = builder.add_root_certificate(cert);
            }
        }
    }

    if let Some(proxy) = proxy {
        let url = Url::parse(proxy).map_err(Failure::permanent)?;
        if !matches!(
            url.scheme(),
            "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
        ) {
            return Err(Failure::permanent("Unsupported proxy scheme"));
        }
        builder = builder.proxy(reqwest::Proxy::all(proxy)?);
    }
    builder.build().map_err(Into::into)
}

pub fn current_progress() -> Option<Progress> {
    current_progress_in(&VISIBLE)
}

fn current_progress_in(visible: &Mutex<Option<Weak<Metrics>>>) -> Option<Progress> {
    let metrics = visible
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .upgrade()?;
    let p = progress_of(&metrics);
    (p.active + p.pending > 0).then_some(p)
}

struct Metrics {
    counters: Counters,
    started: Instant,
}
static VISIBLE: Mutex<Option<Weak<Metrics>>> = Mutex::new(None);
fn progress_of(metrics: &Metrics) -> Progress {
    let c = &metrics.counters;
    let active = c.active.load(Relaxed);
    let completed = c.completed.load(Relaxed);
    let failed = c.failed.load(Relaxed);
    let bytes = c.bytes.load(Relaxed);
    let elapsed = metrics.started.elapsed();
    Progress {
        active,
        connections: c.connections.load(Relaxed),
        completed,
        failed,
        pending: c
            .submitted
            .load(Relaxed)
            .saturating_sub(active + completed + failed),
        retried: c.retried.load(Relaxed),
        downloaded_bytes: bytes,
        total_bytes: c.total.load(Relaxed),
        verified_bytes: c.verified.load(Relaxed),
        elapsed,
        last_file_elapsed: Duration::from_micros(c.file_micros.load(Relaxed)),
        mib_per_second: bytes as f64 / (1 << 20) as f64 / elapsed.as_secs_f64().max(0.001),
    }
}

struct BatchPending {
    metrics: Arc<Metrics>,
    remaining: u64,
}
impl Drop for BatchPending {
    fn drop(&mut self) {
        self.metrics
            .counters
            .failed
            .fetch_add(self.remaining, Relaxed);
    }
}

/// How much of `artifact`'s `size` bytes its partial file does not hold yet: an estimate, for
/// the full-disk message.
fn still_needed(artifact: &Artifact, size: u64) -> u64 {
    let folder = artifact.path.parent().unwrap_or(Path::new("."));
    let partial = PartialPaths::for_artifact(folder, artifact).data;
    // A pre-sized partial is sparse: count the blocks it has, not its length.
    #[cfg(unix)]
    let held =
        std::fs::metadata(partial).map_or(0, |m| std::os::unix::fs::MetadataExt::blocks(&m) * 512);
    #[cfg(not(unix))]
    let held = std::fs::metadata(partial).map_or(0, |m| m.len());
    size.saturating_sub(held)
}
#[cfg(test)]
#[path = "downloads/tests.rs"]
mod tests;
