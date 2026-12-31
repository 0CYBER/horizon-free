use super::{Bounds, Download, Downloader, Kind};
use std::sync::atomic::{AtomicUsize, Ordering};

fn downloader(name: &str, bounds: Bounds, fetch: fn(&str) -> Option<Vec<u8>>) -> Downloader {
    let root =
        std::env::temp_dir().join(format!("horizon-test-skin-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut d = Downloader::new(root);
    d.fetch = fetch;
    d.bounds = bounds;
    d
}

fn url(i: usize) -> String {
    format!("https://textures.example/texture/skin{i:05}")
}

/// Asks again until the texture's download has settled.
fn wait(d: &mut Downloader, url: &str) -> Download {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let state = d.state(Kind::Skin, url);
        if state != Download::Pending || std::time::Instant::now() > deadline {
            return state;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

static RUNNING: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// How many gated fetches may finish: the test, not the clock, decides when one ends. One gate
/// per test, since tests run side by side.
struct Gate(std::sync::Mutex<usize>, std::sync::Condvar);
impl Gate {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(0), std::sync::Condvar::new())
    }
    fn permit(&self, count: usize) {
        *self.0.lock().unwrap() += count;
        self.1.notify_all();
    }
    fn pass(&self) {
        *self
            .1
            .wait_while(self.0.lock().unwrap(), |p| *p == 0)
            .unwrap() -= 1;
    }
}
static THREADS: Gate = Gate::new();
static DUE: Gate = Gate::new();

/// A fetch that ends only when the test grants it a permit, and counts how many run at once.
fn gated_failure(_: &str) -> Option<Vec<u8>> {
    let now = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
    PEAK.fetch_max(now, Ordering::SeqCst);
    THREADS.pass();
    RUNNING.fetch_sub(1, Ordering::SeqCst);
    None
}

/// The same, not counted: tests run side by side, and the count is another test's.
fn sleepy_failure(_: &str) -> Option<Vec<u8>> {
    std::thread::sleep(std::time::Duration::from_millis(20));
    None
}

/// A tab list of 60 players names 60 textures at once: no more than the bound run together,
/// a waiting one starts only once a running one has finished, and every one ends. Every frame
/// asks again. No fetch ends before the test lets it, so nothing here depends on timing.
#[test]
fn downloads_run_a_few_at_a_time_and_the_late_ones_start_later() {
    let bounds = Bounds {
        states: 4096,
        resources: 4096,
        downloads: 4,
    };
    let mut d = downloader("threads", bounds, gated_failure);
    let urls: Vec<String> = (0..60).map(url).collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    // Asked all at once: four started, and the others were not even recorded.
    let states: Vec<Download> = urls.iter().map(|u| d.state(Kind::Skin, u)).collect();
    assert!(states.iter().all(|s| *s == Download::Pending));
    assert_eq!(d.in_flight, 4);
    assert_eq!(d.states.len(), 4);
    // One finishes: its place is free, and nothing new started on its own.
    THREADS.permit(1);
    while d.in_flight == 4 {
        assert!(
            std::time::Instant::now() < deadline,
            "the permitted fetch never ended"
        );
        d.state(Kind::Skin, &urls[0]);
        std::thread::yield_now();
    }
    assert_eq!(d.in_flight, 3);
    assert_eq!(d.states.len(), 4);
    // The next texture asked takes that place, and only that one.
    let states: Vec<Download> = urls.iter().map(|u| d.state(Kind::Skin, u)).collect();
    assert_eq!(d.in_flight, 4);
    assert_eq!(d.states.len(), 5);
    assert_eq!(states.iter().filter(|s| **s == Download::Failed).count(), 1);
    // The rest may finish: each frame starts the waiting ones as places come free.
    THREADS.permit(usize::MAX / 2);
    loop {
        let states: Vec<Download> = urls.iter().map(|u| d.state(Kind::Skin, u)).collect();
        if states.iter().all(|s| *s == Download::Failed) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{} still pending",
            states.iter().filter(|s| **s == Download::Pending).count()
        );
        std::thread::yield_now();
    }
    assert!(
        PEAK.load(Ordering::SeqCst) <= 4,
        "{}",
        PEAK.load(Ordering::SeqCst)
    );
    assert_eq!(d.states.len(), 60);
    assert_eq!(d.in_flight, 0);
}

/// More textures than `states` holds: the map keeps to its bound, the oldest settled ones go
/// (and their failure time with them), and one that went is asked again as a new texture.
#[test]
fn the_states_keep_to_their_bound_and_drop_the_oldest() {
    let bounds = Bounds {
        states: 8,
        resources: 4096,
        downloads: 16,
    };
    let mut d = downloader("states", bounds, |_| None);
    for i in 0..40 {
        let u = url(i);
        assert_eq!(wait(&mut d, &u), Download::Failed, "{i}");
        assert!(d.states.len() <= 8 && d.state_order.len() == d.states.len());
        assert!(d.failed.len() <= 8);
    }
    let kept: Vec<usize> = (0..40)
        .filter(|i| {
            d.states
                .contains_key(&(Kind::Skin, super::texture_hash(&url(*i)).unwrap()))
        })
        .collect();
    assert_eq!(kept, (32..40).collect::<Vec<_>>());
    // The first one went: asked again, it starts again (and fails again).
    assert_eq!(d.state(Kind::Skin, &url(0)), Download::Pending);
    assert_eq!(d.in_flight, 1);
}

/// A fetch that panics, as a decoder can on a body a server chose.
fn panicking(_: &str) -> Option<Vec<u8>> {
    panic!("a fetch that panics, on purpose");
}

/// A thread that panics before it answers still gives its place back: with two places and six
/// textures whose fetch panics, every one settles as failed instead of the places staying
/// taken for good.
#[test]
fn a_download_that_panics_gives_its_place_back() {
    let bounds = Bounds {
        states: 4096,
        resources: 4096,
        downloads: 2,
    };
    let mut d = downloader("panics", bounds, panicking);
    for i in 0..6 {
        assert_eq!(wait(&mut d, &url(i)), Download::Failed, "{i}");
    }
    assert_eq!(d.in_flight, 0);
    assert_eq!(d.states.len(), 6);
}

/// A fetch that ends only when the test lets it, so the test asks between its start and end.
fn due_failure(_: &str) -> Option<Vec<u8>> {
    DUE.pass();
    None
}

/// A failure whose wait is over is retried like a new texture: not while every place is taken
/// (it keeps answering `Failed`, and starts nothing), and as soon as one is free.
#[test]
fn a_failure_that_is_due_waits_for_a_free_place() {
    let bounds = Bounds {
        states: 4096,
        resources: 4096,
        downloads: 1,
    };
    let mut d = downloader("due", bounds, due_failure);
    let wait_time = d.retry_after;
    DUE.permit(1);
    assert_eq!(wait(&mut d, &url(0)), Download::Failed);
    // Another texture takes the only place; the first one's retry becomes due but has to wait.
    assert_eq!(d.state(Kind::Skin, &url(1)), Download::Pending);
    d.retry_after = std::time::Duration::ZERO;
    assert_eq!(d.state(Kind::Skin, &url(0)), Download::Failed);
    assert_eq!(d.in_flight, 1);
    d.retry_after = wait_time;
    DUE.permit(1);
    assert_eq!(wait(&mut d, &url(1)), Download::Failed);
    // The place is free: the retry starts.
    d.retry_after = std::time::Duration::ZERO;
    assert_eq!(d.state(Kind::Skin, &url(0)), Download::Pending);
    assert_eq!(d.in_flight, 1);
    DUE.permit(1);
}

/// A texture that is running is never the one dropped, however many settle behind it.
#[test]
fn a_running_download_keeps_its_place_in_the_states() {
    let bounds = Bounds {
        states: 2,
        resources: 4096,
        downloads: 16,
    };
    let mut d = downloader("running", bounds, sleepy_failure);
    assert_eq!(d.state(Kind::Skin, &url(0)), Download::Pending);
    for i in 1..6 {
        d.set_state((Kind::Cape, format!("settled{i}")), Download::Ready);
    }
    assert_eq!(
        d.states
            .get(&(Kind::Skin, super::texture_hash(&url(0)).unwrap())),
        Some(&Download::Pending)
    );
    assert!(d.states.len() <= 3);
    assert_eq!(wait(&mut d, &url(0)), Download::Failed);
}

/// `resources` keeps to its bound too: a server's `texture` ids, one for each unique one, no
/// longer pile up, and one that was dropped is read from the packs again.
#[test]
fn the_resource_textures_keep_to_their_bound() {
    let bounds = Bounds {
        states: 4096,
        resources: 8,
        downloads: 16,
    };
    let mut d = downloader("resources", bounds, |_| None);
    for i in 0..40 {
        d.resource(&format!("patch/n/{i}"), "n", &format!("t{i}"));
        assert!(d.resources.len() <= 8 && d.resource_order.len() == d.resources.len());
    }
    let kept: Vec<usize> = (0..40)
        .filter(|i| d.resources.contains_key(&format!("patch/n/{i}")))
        .collect();
    assert_eq!(kept, (32..40).collect::<Vec<_>>());
    // Forgetting one by hand (as `again` does) leaves no stale key behind.
    d.forget_resource("patch/n/35");
    assert_eq!(d.resource_order.len(), d.resources.len());
    assert!(!d.resource_order.iter().any(|l| l == "patch/n/35"));
    // New packs start the count over.
    d.set_resource_root(horizon_assets::resource_source::ResourceSource::directory(
        std::env::temp_dir(),
    ));
    assert!(d.resources.is_empty() && d.resource_order.is_empty());
}

#[test]
fn base64_decode_allows_java_nonzero_trailing_bits() {
    // Canonical base64 of b"f" is "Zg==" (low 4 bits of 'g' are 0).
    // Replacing 'g' (32 = 0b10_0000) with 'v' (47 = 0b10_1111) sets all 4 trailing bits;
    // java.util.Base64.getDecoder().decode ignores them and yields b"f".
    assert_eq!(
        super::base64_decode("Zv==").as_deref(),
        Some(b"f".as_slice())
    );
    assert_eq!(super::base64_decode("Zv").as_deref(), Some(b"f".as_slice()));
    // Java rejects incomplete padding whenever '=' is present.
    assert_eq!(super::base64_decode("Zv="), None);
    assert_eq!(super::base64_decode("Zg="), None);

    // A real textures JSON payload whose trailing bits are nonzero still unpacks the skin URL.
    let json = r#"{"textures":{"SKIN":{"url":"https://textures.minecraft.net/texture/abcdef"}}}"#;
    assert_eq!(json.len() % 3, 2);
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut bytes = STANDARD.encode(json.as_bytes()).into_bytes();
    assert_eq!(bytes.last(), Some(&b'='));
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let last_sym_idx = bytes.len() - 2;
    let val = alphabet
        .iter()
        .position(|&b| b == bytes[last_sym_idx])
        .unwrap();
    // Flip the 2 unused low bits to nonzero (0b11).
    bytes[last_sym_idx] = alphabet[val | 0b11];
    let encoded = String::from_utf8(bytes).unwrap();
    assert!(STANDARD.decode(&encoded).is_err());

    let textures = super::unpack(&encoded, super::Signature::Signed, &super::TEXTURE_URIS);
    assert_eq!(
        textures.skin.as_deref(),
        Some("https://textures.minecraft.net/texture/abcdef")
    );
}
