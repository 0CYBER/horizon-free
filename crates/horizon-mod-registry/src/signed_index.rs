use crate::{App, Refusal};
use axum::{
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use horizon_platform::mod_package::index::record::MAX_INDEX;
use horizon_release_sign::{
    dist,
    dist_store::{self, Anchor},
    sha256_hex,
};
use std::{
    io::{self, Read},
    net::{SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const FRESH: Duration = Duration::from_secs(30);
const DEADLINE: Duration = Duration::from_secs(7);

type Entry = (Instant, Result<Bytes, ()>);

pub(super) struct Cache {
    // Keep the roles and sequence checkpoint beside the database on the service's volume.
    records: Option<PathBuf>,
    current: Arc<Mutex<Option<Entry>>>,
    lookup: Arc<Mutex<()>>,
}

impl Cache {
    pub(super) fn new(database: &Path) -> Self {
        Self {
            records: (database != Path::new(":memory:")).then(|| {
                if database
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("dist"))
                {
                    database.with_extension("dist-records")
                } else {
                    database.with_extension("dist")
                }
            }),
            current: Arc::default(),
            lookup: Arc::default(),
        }
    }
}

pub(super) async fn serve(State(app): State<App>) -> Result<Response, Refusal> {
    let unavailable = || {
        Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The signed registry is unavailable.",
        )
    };
    // Include time queued behind an existing refresh and any OS-level delays.
    let deadline = Instant::now() + DEADLINE;
    let body = tokio::time::timeout_at(deadline.into(), cached(app, deadline))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response())
}

async fn cached(app: App, deadline: Instant) -> Result<Bytes, ()> {
    let cache = &app.0.signed_index;
    let mut current = cache.current.clone().lock_owned().await;
    if let Some((_, body)) = current.as_ref().filter(|(at, _)| at.elapsed() < FRESH) {
        return body.clone();
    }
    // A disconnected request must not release the lock while its worker is still fetching.
    tokio::task::spawn_blocking(move || {
        let body = fetch(&app, deadline)
            .map_err(|error| eprintln!("signed registry refresh failed: {error}"));
        *current = Some((Instant::now(), body.clone()));
        body
    })
    .await
    .map_err(|_| ())?
}

// ureq's request timeout excludes getaddrinfo. A stalled system lookup can outlive
// the request, so allow only one outstanding lookup even across cache expirations.
fn resolve_before(
    gate: &Arc<Mutex<()>>,
    deadline: Instant,
    lookup: impl FnOnce() -> io::Result<Vec<SocketAddr>> + Send + 'static,
) -> io::Result<Vec<SocketAddr>> {
    let permit = gate
        .clone()
        .try_lock_owned()
        .map_err(|_| io::ErrorKind::WouldBlock)?;
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new().spawn(move || {
        let result = lookup();
        drop(permit);
        let _ = send.send(result);
    })?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| io::ErrorKind::TimedOut)?
}

fn fetch(app: &App, deadline: Instant) -> Result<Bytes, String> {
    let cache = &app.0.signed_index;
    let records = cache
        .records
        .as_deref()
        .ok_or("no persistent registry storage")?;
    let gate = cache.lookup.clone();
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(deadline.saturating_duration_since(Instant::now()))
        .resolver(move |addr: &str| {
            let addr = addr.to_owned();
            resolve_before(&gate, deadline, move || {
                addr.to_socket_addrs().map(Iterator::collect)
            })
        })
        .build();
    let get = |url: &str, limit: usize| -> Result<Option<Vec<u8>>, String> {
        let now = Instant::now();
        if now >= deadline {
            return Err("registry refresh timed out".into());
        }
        let response = match agent.get(url).timeout(deadline - now).call() {
            Ok(response) => response,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        if response.status() != 200 {
            return Err(format!("unexpected registry status {}", response.status()));
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("registry response is larger than its limit".into());
        }
        Ok(Some(bytes))
    };
    refresh(records, &Anchor::built_in(), &app.0.ratings, get)
}

fn refresh(
    records: &Path,
    anchor: &Anchor,
    database: &std::sync::Mutex<crate::ratings::Ratings>,
    mut get: impl FnMut(&str, usize) -> Result<Option<Vec<u8>>, String>,
) -> Result<Bytes, String> {
    dist_store::private_dir(records, anchor)?;
    let base = horizon_addresses::DIST_BASES[0];
    let origin = base
        .strip_suffix("{tag}/{file}")
        .ok_or("invalid built-in distribution base")?;
    let metadata = format!("{origin}dist/");
    let mut received = None;
    let mut transport_error = None;
    // The store also tries bases named in older lists. Only request registry metadata and
    // numbered roles from the built-in mirror, never arbitrary paths or the releases list.
    let refreshed = dist_store::refresh(records, anchor, &[base.into()], |url, limit| {
        let name = url.strip_prefix(&metadata).unwrap_or_default();
        let role = name
            .strip_prefix("roles-")
            .and_then(|s| s.strip_suffix(".json"))
            .is_some_and(|epoch| !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()));
        if !role && name != "registry.json" {
            return Err("unused distribution path".into());
        }
        let bytes = get(url, limit)
            .inspect_err(|e| transport_error = Some(e.clone()))?
            .ok_or("missing distribution file")?;
        if !role {
            received = Some(sha256_hex(&bytes));
        }
        Ok(bytes)
    })?;
    if let Some(error) = transport_error {
        return Err(error);
    }
    // The launcher's offline fallback may retain a previous list after a refused refresh.
    // Publish only the envelope just fetched, accepted against the persistent checkpoint.
    let list = refreshed.snapshot.list(dist::Kind::Registry)?;
    if refreshed.roles != dist::WalkEnd::Current || received.as_ref() != Some(&list.digest) {
        return Err("the mirror did not supply a current verified registry".into());
    }
    let accepted = database
        .lock()
        .map_err(|_| "registry database lock failed")?
        .accept_catalogue(list)
        .map_err(|e| e.to_string())?;
    if !accepted {
        return Err("the signed registry conflicts with the database checkpoint".into());
    }
    let registry = refreshed.snapshot.registry()?;
    let pin = &registry.index;
    if pin.size > MAX_INDEX {
        return Err("registry index is larger than the website can serve".into());
    }
    // The site only serves the mirror's mod paths. Follow the signed pin on that mirror.
    let object_base = format!("{origin}mods/{{tag}}/{{file}}");
    if !registry.bases.contains(&object_base) {
        return Err("the signed registry does not name this mirror".into());
    }
    let bytes = get(
        &dist::fill(&object_base, "objects", &pin.sha256),
        pin.size as usize,
    )?
    .ok_or("missing registry index")?;
    if bytes.len() as u64 != pin.size || sha256_hex(&bytes) != pin.sha256 {
        return Err("registry index failed its signed size or digest check".into());
    }
    Ok(bytes.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dist::{Envelope, Kind, Root};
    use horizon_release_sign::SigningKey;
    use serde_json::json;

    #[test]
    fn stalled_dns_times_out_and_cannot_accumulate_workers() {
        let gate = Arc::default();
        let (release, stalled) = mpsc::channel();
        let result = resolve_before(
            &gate,
            Instant::now() + Duration::from_millis(20),
            move || {
                let _ = stalled.recv_timeout(Duration::from_secs(5));
                Ok(Vec::new())
            },
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        let retry = resolve_before(&gate, Instant::now() + DEADLINE, || Ok(Vec::new()));
        assert_eq!(retry.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        release.send(()).unwrap();
    }

    #[test]
    fn a_database_named_like_the_checkpoint_still_has_private_storage() {
        let dir = std::env::temp_dir().join(format!("registry-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let database = dir.join("ratings.dist");
        let ratings = crate::ratings::Ratings::open(&database).unwrap();
        let cache = Cache::new(&database);
        dist_store::private_dir(cache.records.as_ref().unwrap(), &Anchor::built_in()).unwrap();
        assert_eq!(
            Cache::new(&dir.join("registry.sqlite3")).records.unwrap(),
            dir.join("registry.dist")
        );
        drop(ratings);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_freshly_accepted_registry_can_publish_its_object() {
        let key = SigningKey::generate().unwrap().0;
        let sign = |kind, seq, body: serde_json::Value| {
            let payload =
                dist::make_payload(kind, 1, seq, "t", body.to_string().as_bytes()).unwrap();
            let mut envelope = Envelope::new(&payload);
            envelope.sign(kind, &key).unwrap();
            envelope.to_bytes()
        };
        let roles = sign(
            Kind::Roles,
            0,
            json!({
                "root": {"keys": [key.public_base64()], "threshold": 1},
                "releases": [], "launcher": [], "registry": [key.public_base64()],
                "floors": {"releases": 0, "registry": 0},
            }),
        );
        let anchor = Anchor {
            root: Root::new(vec![key.public()], 1).unwrap(),
            chain: &[&roles],
        };
        let dir = std::env::temp_dir().join(format!("registry-{}", anchor.root.digest()));
        std::fs::create_dir(&dir).unwrap();
        let records = dir.join("registry.dist");
        let database_path = dir.join("registry.sqlite3");
        let index = br#"{"schema":1,"projects":[]}"#;
        let digest = sha256_hex(index);
        let list = |seq| {
            sign(
                Kind::Registry,
                seq,
                json!({
                    "index": {"size": index.len(), "sha256": digest},
                    "bases": ["https://dl.playhorizon.dev/mods/{tag}/{file}"],
                }),
            )
        };
        let load = |registry: Option<Vec<u8>>, object: &[u8]| {
            let database =
                std::sync::Mutex::new(crate::ratings::Ratings::open(&database_path).unwrap());
            refresh(&records, &anchor, &database, |url, _| match url {
                "https://dl.playhorizon.dev/dist/registry.json" => Ok(registry.clone()),
                "https://dl.playhorizon.dev/dist/roles-2.json" => Ok(None),
                _ if url == format!("https://dl.playhorizon.dev/mods/objects/{digest}") => {
                    Ok(Some(object.to_vec()))
                }
                _ => panic!("unexpected mirror request {url}"),
            })
        };
        assert_eq!(load(Some(list(2)), index).unwrap().as_ref(), index);
        assert!(load(Some(list(1)), index).is_err());
        assert!(load(None, index).is_err());
        assert!(load(Some(b"invalid".to_vec()), index).is_err());
        assert!(load(Some(list(2)), br#"{"schema":2,"projects":[]}"#).is_err());
        assert_eq!(load(Some(list(2)), index).unwrap().as_ref(), index);
        // A recovery with only the SQLite backup must still reject an older signed list.
        std::fs::remove_dir_all(&records).unwrap();
        assert!(load(Some(list(1)), index).is_err());
        assert_eq!(load(Some(list(2)), index).unwrap().as_ref(), index);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn signed_index_accepts_over_4_mib_and_refuses_over_16_mib() {
        let key = SigningKey::generate().unwrap().0;
        let sign = |kind, seq, body: serde_json::Value| {
            let payload =
                dist::make_payload(kind, 1, seq, "t", body.to_string().as_bytes()).unwrap();
            let mut envelope = Envelope::new(&payload);
            envelope.sign(kind, &key).unwrap();
            envelope.to_bytes()
        };
        let roles = sign(
            Kind::Roles,
            0,
            json!({
                "root": {"keys": [key.public_base64()], "threshold": 1},
                "releases": [], "launcher": [], "registry": [key.public_base64()],
                "floors": {"releases": 0, "registry": 0},
            }),
        );
        let anchor = Anchor {
            root: Root::new(vec![key.public()], 1).unwrap(),
            chain: &[&roles],
        };
        let dir = std::env::temp_dir().join(format!("registry-cap-{}", anchor.root.digest()));
        std::fs::create_dir(&dir).unwrap();
        let records = dir.join("registry.dist");
        let database_path = dir.join("registry.sqlite3");

        let over_4_mib = vec![b'a'; (4 << 20) + 1];
        let digest = sha256_hex(&over_4_mib);
        let accepted_list = sign(
            Kind::Registry,
            1,
            json!({
                "index": {"size": over_4_mib.len(), "sha256": digest},
                "bases": ["https://dl.playhorizon.dev/mods/{tag}/{file}"],
            }),
        );
        let database =
            std::sync::Mutex::new(crate::ratings::Ratings::open(&database_path).unwrap());
        let fetched = refresh(&records, &anchor, &database, |url, _| match url {
            "https://dl.playhorizon.dev/dist/registry.json" => Ok(Some(accepted_list.clone())),
            "https://dl.playhorizon.dev/dist/roles-2.json" => Ok(None),
            _ if url == format!("https://dl.playhorizon.dev/mods/objects/{digest}") => {
                Ok(Some(over_4_mib.clone()))
            }
            _ => panic!("unexpected mirror request {url}"),
        })
        .unwrap();
        assert_eq!(fetched.len(), (4 << 20) + 1);

        let over_16_mib_list = sign(
            Kind::Registry,
            2,
            json!({
                "index": {"size": (16u64 << 20) + 1, "sha256": digest},
                "bases": ["https://dl.playhorizon.dev/mods/{tag}/{file}"],
            }),
        );
        let refused = refresh(&records, &anchor, &database, |url, _| match url {
            "https://dl.playhorizon.dev/dist/registry.json" => Ok(Some(over_16_mib_list.clone())),
            "https://dl.playhorizon.dev/dist/roles-2.json" => Ok(None),
            _ => panic!("unexpected mirror request {url}"),
        })
        .unwrap_err();
        assert!(refused.contains("larger"), "unexpected error: {refused}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
