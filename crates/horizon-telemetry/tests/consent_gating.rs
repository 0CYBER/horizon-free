//! Nothing leaves the machine without consent: a local mock server counts every connection the
//! uploader opens, and with the player's consent missing, outdated or withdrawn there are none.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use horizon_telemetry::batch;
use horizon_telemetry::payload::{Bug, Crash, Payload, Perf, Source};
use horizon_telemetry::upload::{self, Flush};
use horizon_telemetry::{Choices, Consent, Item, Kind, outbox};

/// What the mock server saw: one entry a connection, `METHOD path` and the body.
type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// An HTTP server on a free local port answering every request with `status`.
fn mock_server(status: u16) -> (String, Seen) {
    mock_server_with(status, || {})
}

/// [`mock_server`], running `before` ahead of each answer.
fn mock_server_with(status: u16, before: impl Fn() + Send + 'static) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let line = request
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            log.lock().unwrap().push((line, body));
            before();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    (url, seen)
}

fn home(name: &str) -> PathBuf {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).unwrap();
    let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("horizon-telemetry-gating-{name}-{suffix}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn answer(home: &Path, choices: Choices) -> Consent {
    let mut consent = Consent::load(home);
    consent.answer(choices);
    consent.save(home).unwrap();
    consent
}

fn crash() -> Item {
    Item::new(
        Source::Game,
        "v0.4.2",
        Payload::Crash(Crash {
            error: "panicked at src/game.rs:1:1".into(),
            ..Crash::default()
        }),
    )
}

fn perf() -> Item {
    Item::new(Source::Game, "v0.4.2", Payload::Perf(Perf::default()))
}

/// Puts an item straight into the outbox, as a game from before a withdrawal left it.
fn leftover(home: &Path, item: &Item, name: &str) {
    let dir = outbox::dir(home);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), serde_json::to_vec(item).unwrap()).unwrap();
}

#[test]
#[ignore = "daily"]
fn never_asked_sends_nothing() {
    let (url, seen) = mock_server(204);
    let home = home("never");
    for item in [crash(), perf()] {
        assert!(!outbox::push(&home, &item).unwrap());
    }
    leftover(&home, &crash(), "000001-crash-a.json");
    assert_eq!(upload::flush(&home, &url), Flush::Nothing);
    assert!(seen.lock().unwrap().is_empty());
    assert!(
        outbox::pending(&home).is_empty(),
        "the leftover is deleted, not kept"
    );
}

#[test]
#[ignore = "daily"]
fn everything_off_sends_nothing_and_deletes_what_waited() {
    let (url, seen) = mock_server(204);
    let home = home("withdrawn");
    answer(&home, Choices::ALL);
    assert!(outbox::push(&home, &crash()).unwrap());
    assert!(outbox::push(&home, &perf()).unwrap());
    answer(&home, Choices::NONE);
    assert_eq!(upload::flush(&home, &url), Flush::Nothing);
    assert!(seen.lock().unwrap().is_empty());
    assert!(outbox::pending(&home).is_empty());
}

#[test]
#[ignore = "daily"]
fn an_outdated_consent_sends_nothing() {
    let (url, seen) = mock_server(204);
    let home = home("outdated");
    let mut consent = answer(&home, Choices::ALL);
    assert!(outbox::push(&home, &crash()).unwrap());
    consent.version = 0;
    consent.save(&home).unwrap();
    assert_eq!(upload::flush(&home, &url), Flush::Nothing);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
#[ignore = "daily"]
fn only_the_allowed_kinds_leave_in_one_compressed_batch() {
    let (url, seen) = mock_server(204);
    let home = home("partial");
    let consent = answer(&home, Choices::ALL);
    for item in [crash(), perf(), crash()] {
        assert!(outbox::push(&home, &item).unwrap());
    }
    answer(
        &home,
        Choices {
            crashes: true,
            ..Choices::NONE
        },
    );
    assert_eq!(
        upload::flush(&home, &url),
        Flush::Sent {
            items: 2,
            batches: 1
        }
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "POST /v1/batch");
    let batch = batch::decode(&seen[0].1).unwrap();
    assert_eq!(batch.install_id, consent.install_id);
    assert!(batch.items.iter().all(|i| i.kind() == Kind::Crash));
    assert_eq!(batch.items.len(), 2);
    assert!(outbox::pending(&home).is_empty());
    drop(seen);
    assert_eq!(upload::flush(&home, &url), Flush::Nothing);
}

#[test]
#[ignore = "daily"]
fn a_failing_server_is_retried_later_and_keeps_the_items() {
    let (url, seen) = mock_server(503);
    let home = home("failing");
    answer(&home, Choices::ALL);
    assert!(outbox::push(&home, &crash()).unwrap());
    assert!(matches!(upload::flush(&home, &url), Flush::Failed(_)));
    assert_eq!(upload::flush(&home, &url), Flush::Later);
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "no second try inside the back-off"
    );
    assert_eq!(outbox::pending(&home).len(), 1);
}

#[test]
#[ignore = "daily"]
fn a_refused_batch_is_dropped() {
    let (url, seen) = mock_server(400);
    let home = home("refused");
    answer(&home, Choices::ALL);
    assert!(outbox::push(&home, &crash()).unwrap());
    assert_eq!(upload::flush(&home, &url), Flush::Later);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(outbox::pending(&home).is_empty());
}

/// A benchmark report of 120,000 random hexadecimal digits, which compresses to about half.
fn noisy(seed: u64) -> Item {
    let mut state = seed;
    let digits = std::iter::repeat_with(|| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        format!("{:016x}", state ^ (state >> 29))
    });
    let mut pad: String = digits.take(120_000 / 16).collect();
    pad.shrink_to_fit();
    let report = serde_json::json!({ "pad": pad });
    Item::new(Source::Launcher, "0.1.5", Payload::Benchmark(report))
}

fn noisy_outbox(name: &str) -> PathBuf {
    let home = home(name);
    answer(&home, Choices::ALL);
    for seed in 0..6 {
        leftover(
            &home,
            &noisy(seed),
            &format!("00000{seed}-benchmark-a.json"),
        );
    }
    home
}

#[test]
#[ignore = "daily"]
fn a_batch_too_large_once_compressed_is_sent_in_halves() {
    let (url, seen) = mock_server(204);
    let home = noisy_outbox("compressed");
    assert_eq!(
        upload::flush(&home, &url),
        Flush::Sent {
            items: 6,
            batches: 2
        }
    );
    for (_, body) in seen.lock().unwrap().iter() {
        assert_eq!(batch::decode(body).unwrap().items.len(), 3);
    }
    assert!(outbox::pending(&home).is_empty());
}

/// Deleting the data or turning it off between two batches keeps the second from leaving.
#[test]
#[ignore = "daily"]
fn a_change_of_consent_stops_the_batches_after_it() {
    let deleted: fn(&mut Consent) = |consent| assert!(consent.reset_install_id());
    let turned_off: fn(&mut Consent) = |consent| consent.answer(Choices::default());
    for (name, change) in [("deleted", deleted), ("turned-off", turned_off)] {
        let home = noisy_outbox(name);
        let at_home = home.clone();
        let (url, seen) = mock_server_with(204, move || {
            // No deletion starts while the batch is out.
            assert!(upload::hold_now(&at_home).unwrap().is_none());
            let mut consent = Consent::load(&at_home);
            change(&mut consent);
            consent.save(&at_home).unwrap();
        });
        let (items, batches) = (3, 1);
        assert_eq!(
            upload::flush(&home, &url),
            Flush::Sent { items, batches },
            "{name}"
        );
        assert_eq!(seen.lock().unwrap().len(), 1, "{name}");
    }
}

/// A folder in the lock file's place can't be locked: from the start, or after the first batch.
#[test]
#[ignore = "daily"]
fn nothing_is_sent_without_the_lock() {
    let block = |home: &Path| {
        let lock = horizon_telemetry::dir(home).join("upload.lock");
        let _ = std::fs::rename(&lock, lock.with_extension("moved"));
        std::fs::create_dir(&lock).unwrap();
    };
    for sent in [0, 1] {
        let home = noisy_outbox("unlocked");
        let at_home = home.clone();
        let (url, seen) = mock_server_with(204, move || block(&at_home));
        if sent == 0 {
            block(&home);
        }
        assert!(matches!(upload::flush(&home, &url), Flush::Failed(_)));
        assert_eq!(seen.lock().unwrap().len(), sent);
        assert_eq!(outbox::pending(&home).len(), 6 - 3 * sent);
        // It goes on once the file can be locked again.
        std::fs::remove_dir(horizon_telemetry::dir(&home).join("upload.lock")).unwrap();
        let (url, _) = mock_server(204);
        assert!(matches!(upload::flush(&home, &url), Flush::Sent { .. }));
        assert!(outbox::pending(&home).is_empty());
    }
}

#[test]
#[ignore = "daily"]
fn a_batch_refused_as_too_large_is_tried_smaller() {
    let (url, seen) = mock_server(413);
    let home = home("too-large");
    answer(&home, Choices::ALL);
    leftover(&home, &crash(), "000001-crash-a.json");
    leftover(&home, &crash(), "000002-crash-b.json");
    assert_eq!(upload::flush(&home, &url), Flush::Later);
    let sizes: Vec<usize> = (seen.lock().unwrap().iter())
        .map(|(_, body)| batch::decode(body).unwrap().items.len())
        .collect();
    assert_eq!(sizes, [2, 1, 1]);
    // Refused on their own too: they can't be sent.
    assert!(outbox::pending(&home).is_empty());
}

#[test]
#[ignore = "daily"]
fn a_refusal_that_is_not_about_the_items_keeps_them() {
    for status in [401, 404, 408, 415, 425] {
        let (url, _) = mock_server(status);
        let home = home("not-the-items");
        answer(&home, Choices::ALL);
        assert!(outbox::push(&home, &crash()).unwrap());
        assert!(matches!(upload::flush(&home, &url), Flush::Failed(_)));
        assert_eq!(outbox::pending(&home).len(), 1, "{status}");
    }
}

#[test]
#[ignore = "daily"]
fn the_preview_is_what_would_be_sent_and_deletion_names_the_install() {
    let (url, seen) = mock_server(204);
    let home = home("preview");
    let consent = answer(
        &home,
        Choices {
            bugs: true,
            ..Choices::NONE
        },
    );
    let bug = Item::new(
        Source::Launcher,
        "0.1.5",
        Payload::Bug(Bug {
            text: "The sky is green".into(),
            ..Bug::default()
        }),
    );
    assert!(outbox::push(&home, &bug).unwrap());
    leftover(&home, &crash(), "000001-crash-a.json");
    let preview: serde_json::Value = serde_json::from_str(&upload::preview(&home)).unwrap();
    assert_eq!(preview["items"].as_array().unwrap().len(), 1);
    assert_eq!(preview["items"][0]["data"]["text"], "The sky is green");
    assert!(seen.lock().unwrap().is_empty(), "previewing sends nothing");
    assert!(
        !preview.to_string().contains(&consent.delete_secret),
        "the preview never shows the delete secret"
    );
    upload::delete_remote(&url, &consent.install_id, &consent.delete_secret).unwrap();
    assert!(upload::delete_remote(&url, "", &consent.delete_secret).is_err());
    assert!(upload::delete_remote(&url, &consent.install_id, "").is_err());
    assert!(
        seen.lock().unwrap().len() == 1,
        "only the proved deletion left"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].0,
        format!("DELETE /v1/installs/{}", consent.install_id)
    );
}

#[test]
#[ignore = "daily"]
fn an_upgraded_install_mints_persists_and_reuses_its_delete_secret() {
    let (url, seen) = mock_server(204);
    let home = home("legacy-secret");
    // Saved before delete secrets existed: current version, ID and choices, but no secret,
    // and the player never re-answers it.
    let mut consent = answer(&home, Choices::ALL);
    consent.delete_secret.clear();
    consent.save(&home).unwrap();
    let id = consent.install_id.clone();
    assert!(outbox::push(&home, &crash()).unwrap());
    assert_eq!(
        upload::flush(&home, &url),
        Flush::Sent {
            items: 1,
            batches: 1
        }
    );
    let saved = Consent::load(&home);
    assert!(horizon_telemetry::consent::is_delete_secret(
        &saved.delete_secret
    ));
    assert_eq!(saved.install_id, id, "the existing ID is kept");
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let sent = batch::decode(&seen[0].1).unwrap();
        assert_eq!(
            sent.delete_hash,
            horizon_telemetry::consent::delete_hash_hex(&saved.delete_secret),
            "the first upgraded batch registers the persisted secret's hash"
        );
    }
    // The next upload reuses that secret instead of minting another the server would refuse.
    assert!(outbox::push(&home, &crash()).unwrap());
    assert_eq!(
        upload::flush(&home, &url),
        Flush::Sent {
            items: 1,
            batches: 1
        }
    );
    assert_eq!(Consent::load(&home).delete_secret, saved.delete_secret);
}

#[test]
fn overlapping_flushes_send_and_count_each_batch_once() {
    use std::sync::mpsc;
    use std::time::Duration;

    let home = home("overlap");
    answer(&home, Choices::ALL);
    for i in 0..65 {
        let mut item = crash();
        item.version = format!("v{i}");
        leftover(&home, &item, &format!("{i}.json"));
    }
    let (other_url, other_seen) = mock_server(204);
    let at_home = home.clone();
    let (tx, rx) = mpsc::channel();
    let (url, seen) = mock_server_with(204, move || {
        let home = at_home.clone();
        let other_url = other_url.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(upload::flush(&home, &other_url));
        });
        // The second launcher must defer while the first owns the queue.
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(Flush::Later));
    });
    assert_eq!(
        upload::flush(&home, &url),
        Flush::Sent {
            items: 65,
            batches: 2
        }
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(other_seen.lock().unwrap().is_empty());
    let versions: std::collections::BTreeSet<_> = seen
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, bytes)| batch::decode(bytes).unwrap().items)
        .map(|item| item.version)
        .collect();
    assert_eq!(versions, (0..65).map(|i| format!("v{i}")).collect());
    assert!(outbox::pending(&home).is_empty());
    let state: serde_json::Value = serde_json::from_slice(
        &std::fs::read(horizon_telemetry::dir(&home).join("upload.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(state["batches"], 2);
}

#[test]
fn clearing_the_queue_without_changing_id_stops_later_batches() {
    let home = home("cleared");
    answer(&home, Choices::ALL);
    for i in 0..65 {
        leftover(&home, &crash(), &format!("{i}.json"));
    }
    let at_home = home.clone();
    let (url, seen) = mock_server_with(204, move || outbox::clear(&at_home).unwrap());
    assert_eq!(
        upload::flush(&home, &url),
        Flush::Sent {
            items: 64,
            batches: 1
        }
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
}
