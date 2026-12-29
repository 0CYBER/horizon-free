use super::*;
use std::io::{BufRead, BufReader, Read, Write};

#[test]
fn short_names_are_scrubbed_and_empty_ones_do_not_corrupt() {
    assert_eq!(
        private("Al went in", None, &["Al".to_string(), String::new()]),
        "<player> went in"
    );
}

#[test]
fn short_names_collected_from_player_files_are_scrubbed() {
    // Through `names`, not just `private`: collecting must keep 1-2 character
    // player names too, or the scrubber never sees them.
    let homes: Vec<std::path::PathBuf> = ["Al", "Bo"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let home = std::env::temp_dir()
                .join(format!("horizon-short-names-{}-{i}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("horizon-player.txt"), format!("{name}\n")).unwrap();
            home
        })
        .collect();
    let refs: Vec<&Path> = homes.iter().map(|h| h.as_path()).collect();
    let collected = names(&refs);
    assert!(collected.iter().any(|n| n == "Al"), "{collected:?}");
    assert!(collected.iter().any(|n| n == "Bo"), "{collected:?}");
    assert_eq!(
        private("Al went in and Bo stayed", None, &collected),
        "<player> went in and <player> stayed"
    );
    for home in &homes {
        let _ = std::fs::remove_dir_all(home);
    }
}

#[test]
fn exotic_case_mappings_do_not_panic_the_scrubber() {
    // 'İ' grows and the Kelvin sign shrinks under lowercasing: matching
    // stays in the original text, and a one-letter name inside a longer
    // token is not a word.
    assert_eq!(private("İİaK", None, &["a".to_string()]), "İİaK");
    assert_eq!(
        private("İ AL total", None, &["al".to_string()]),
        "İ <player> total"
    );
    assert_eq!(
        private("Already al", None, &["al".to_string()]),
        "Already <player>"
    );
}

#[test]
fn overlapping_match_after_a_partial_one_is_scrubbed_on_both_paths() {
    // After a match that is not a whole word the scan steps one byte, so a
    // whole-word match overlapping it is still found (and scrubbed): against
    // `x-x` in `ax-x-x`, the match at byte 1 is part of a longer name, the one
    // at byte 3 is a whole word.
    let names = ["x-x".to_string()];
    assert_eq!(private("ax-x-x", None, &names), "ax-<player>");
    // The same text through the general (non-ASCII) path must agree.
    assert_eq!(private("ax-x-x Ü", None, &names), "ax-<player> Ü");
}

#[test]
fn one_and_two_character_names_are_scrubbed_on_both_paths() {
    for name in ["a", "al"] {
        let names = [name.to_string()];
        let text = format!("{name} went {name}x x{name}");
        let expected = format!("<player> went {name}x x{name}");
        assert_eq!(
            private(&text, None, &names),
            expected,
            "{name} (ASCII path)"
        );
        assert_eq!(
            private(&format!("{text} Ü"), None, &names),
            format!("{expected} Ü"),
            "{name} (general path)"
        );
    }
}

#[test]
fn search_matches_every_word_in_any_case() {
    assert!(matches(
        "[12:00:01] [Render thread/WARN]: Missing texture",
        "warn texture"
    ));
    assert!(!matches("[12:00:01] [Render thread/INFO]: Loaded", "warn"));
    assert!(matches("anything", "  "));
}

#[test]
fn ascii_ci_search_agrees_with_naive_window_scan() {
    // Independent oracle: the naive window scan `contains_ascii_ci` replaced.
    fn naive(haystack: &[u8], needle: &[u8]) -> bool {
        needle.len() <= haystack.len()
            && haystack
                .windows(needle.len())
                .any(|w| w.eq_ignore_ascii_case(needle))
    }
    // Seeded LCG (Numerical Recipes constants), so the cases are deterministic.
    let mut state: u64 = 0x853c_49e6_748f_ea9b;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 32) as usize
    };
    let alphabet = b"aAbB_xX09-";
    for _ in 0..4_000 {
        let haystack: Vec<u8> = (0..next() % 41)
            .map(|_| alphabet[next() % alphabet.len()])
            .collect();
        let mut needle: Vec<u8> = (0..1 + next() % 8)
            .map(|_| alphabet[next() % alphabet.len()])
            .collect();
        // Often plant a case-flipped slice of the haystack, so hits (and the
        // overlaps around them) are exercised, not just misses.
        if !haystack.is_empty() && next() % 2 == 0 {
            let at = next() % haystack.len();
            let take = needle.len().min(haystack.len() - at);
            needle = haystack[at..at + take].to_vec();
            for b in &mut needle {
                if next() % 2 == 0 {
                    b.make_ascii_lowercase();
                } else {
                    b.make_ascii_uppercase();
                }
            }
        }
        assert_eq!(
            contains_ascii_ci(&haystack, &needle),
            naive(&haystack, &needle),
            "haystack={haystack:?} needle={needle:?}"
        );
    }
    // A 600-byte needle (past any fixed-size tier) still agrees with the oracle,
    // hit and miss: planted case-flipped in a haystack, and unplanted.
    let haystack: Vec<u8> = (0..2_000)
        .map(|_| alphabet[next() % alphabet.len()])
        .collect();
    let needle: Vec<u8> = (0..600)
        .map(|_| alphabet[next() % alphabet.len()])
        .collect();
    assert_eq!(
        contains_ascii_ci(&haystack, &needle),
        naive(&haystack, &needle),
        "long needle"
    );
    let mut planted = haystack.clone();
    let flipped: Vec<u8> = needle
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if i % 2 == 0 {
                b.to_ascii_lowercase()
            } else {
                b.to_ascii_uppercase()
            }
        })
        .collect();
    planted[700..700 + flipped.len()].copy_from_slice(&flipped);
    assert!(contains_ascii_ci(&planted, &needle), "long needle planted");
    assert_eq!(
        contains_ascii_ci(&planted, &needle),
        naive(&planted, &needle),
        "long needle planted vs oracle"
    );
    // Periodic needles past 512 bytes: the short-period case, hit at the very end
    // and missed by the last byte.
    let sea = vec![b'a'; 300_000];
    let mut needle = vec![b'A'; 599];
    needle.push(b'b');
    assert!(!contains_ascii_ci(&sea, &needle), "600-byte needle, no b");
    let mut hit = sea.clone();
    let at = hit.len() - needle.len();
    hit[at..].copy_from_slice(&needle);
    assert!(
        contains_ascii_ci(&hit, &needle),
        "600-byte needle at the end"
    );
    let mut all_a = vec![b'a'; 600];
    assert!(contains_ascii_ci(&sea[..1_000], &all_a), "600 a's");
    all_a[599] = b'B';
    assert!(
        !contains_ascii_ci(&sea[..1_000], &all_a),
        "599 a's then b, no b"
    );
    // Adversarial long line: every window almost matches a 255-byte needle
    // (`a`*254 + `b` against a sea of `a`), the old scan's worst case.
    let mut needle = vec![b'a'; 254];
    needle.push(b'B');
    let sea = vec![b'a'; 300_000];
    assert!(!contains_ascii_ci(&sea, &needle), "no b anywhere");
    let mut hit = sea.clone();
    *hit.last_mut().unwrap() = b'b';
    assert!(contains_ascii_ci(&hit, &needle), "b at the very end");
    // Overlapping partial match at the end, wrong last byte: still no hit.
    let mut miss = sea;
    *miss.last_mut().unwrap() = b'c';
    let mut needle = vec![b'a'; 254];
    needle.push(b'b');
    assert!(!contains_ascii_ci(&miss, &needle));
}

#[test]
fn the_shared_log_has_no_home_folder_or_names() {
    let log = "Loading /Users/ludovicmarie/Library/Application Support/horizon/options.txt\n\
               C:\\Users\\ludovicmarie\\AppData\\horizon too\n\
               Ludo47 joined the game\n\
               <ludo47> hi, Ludo470 is someone else\n\
               user LUDOVICMARIE on ludovicmarie-mac\n";
    let names = vec!["ludovicmarie".to_string(), "Ludo47".to_string()];
    let out = private(log, Some(Path::new("/Users/ludovicmarie")), &names);
    assert_eq!(
        out,
        "Loading ~/Library/Application Support/horizon/options.txt\n\
         C:~\\AppData\\horizon too\n\
         <player> joined the game\n\
         <<player>> hi, Ludo470 is someone else\n\
         user <player> on <player>-mac\n"
    );
}

#[test]
fn a_name_that_marks_a_token_does_not_keep_the_token_in_the_log() {
    let names = vec!["token".to_string(), "accessToken".to_string()];
    let out = private("token:abc123:069a79f4 --accessToken sekret", None, &names);
    assert!(!out.contains("abc123") && !out.contains("sekret"), "{out}");
    let home = Path::new("/home/Session ID is");
    let out = private("/home/Session ID is abc123", Some(home), &[]);
    assert!(!out.contains("abc123"), "{out}");
}

#[test]
fn a_long_log_sends_its_end() {
    let log: String = (0..30_000).map(|i| format!("line {i}\n")).collect();
    let sent = fit(&log);
    assert_eq!(sent.lines().count(), MAX_LINES);
    assert!(sent.starts_with("line 5000\n") && sent.ends_with("line 29999\n"));
    assert_eq!(fit("short\n"), "short\n");
    // Prefer the last complete line over a partial tail of an earlier huge line.
    let log = format!("{}\nlast complete line\r\n", "x".repeat(MAX_BYTES));
    assert_eq!(fit(&log), "last complete line\r\n");
}

#[test]
fn a_single_huge_line_still_sends_its_end() {
    let text = "x".repeat(11 << 20);
    let sent = fit(&text);
    assert_eq!(sent.len(), MAX_BYTES, "the last 10 MiB of the one line");
    // 3-byte characters: the cut lands mid-character (12,000,000 - 10,485,760
    // is 2 mod 3), so keeping the suffix whole exercises the boundary advance.
    let text = "€".repeat(4_000_000);
    let sent = fit(&text);
    assert_eq!(sent.len(), MAX_BYTES - 1, "cut at the next char boundary");
}

#[test]
fn a_huge_final_line_with_newline_still_sends_its_end() {
    // A terminal line ending belongs to that line, rather than a following empty line.
    let text = format!("{}end\n", "x".repeat(11 << 20));
    let sent = fit(&text);
    assert_eq!(sent.len(), MAX_BYTES);
    assert!(sent == &text[text.len() - MAX_BYTES..]);

    let text = format!("earlier line\r\n{}end\r\n", "x".repeat(11 << 20));
    let sent = fit(&text);
    assert_eq!(sent.len(), MAX_BYTES);
    assert!(sent == &text[text.len() - MAX_BYTES..]);
}

#[test]
fn a_huge_final_unicode_line_with_newline_keeps_whole_characters() {
    // 12,000,002 bytes: the byte cap starts one byte into a 3-byte character.
    let text = format!("{}x\n", "\u{20ac}".repeat(4_000_000));
    let sent = fit(&text);
    assert_eq!(sent.len(), MAX_BYTES - 2);
    let expected = format!("{}x\n", "\u{20ac}".repeat((MAX_BYTES - 4) / 3));
    assert!(sent == expected);
}

#[test]
fn an_unterminated_last_line_counts_toward_the_cap() {
    let mut text = (0..=MAX_LINES)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.matches('\n').count(), MAX_LINES);
    let sent = fit(&text);
    assert_eq!(sent.lines().count(), MAX_LINES);
    assert!(sent.starts_with("line1\n"), "{:.20}", sent);
    text.push('\n');
    assert_eq!(fit(&text).lines().count(), MAX_LINES);
}

/// A one-request HTTP server that answers `body` and hands back what it was sent. If no request
/// arrives within ten seconds it fails instead of waiting forever.
fn stub(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let served = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline, "stub got no request");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => panic!("stub could not accept: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
            head.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut sent = vec![0; length];
        reader.read_exact(&mut sent).unwrap();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        reader.get_mut().write_all(reply.as_bytes()).unwrap();
        head + &String::from_utf8(sent).unwrap()
    });
    (url, served)
}

/// Serialises the tests that set the paste URL or the launcher's proxy.
static SHARE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Puts environment variables back how they were.
struct SavedEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl SavedEnv {
    fn take(names: &[&'static str]) -> Self {
        let saved = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect();
        for name in names {
            std::env::remove_var(name);
        }
        SavedEnv(saved)
    }
}

impl Drop for SavedEnv {
    fn drop(&mut self) {
        for (name, value) in &self.0 {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

/// Clears the announced proxy, even when a test panics with one still set.
struct ProxyOff;

impl Drop for ProxyOff {
    fn drop(&mut self) {
        crate::proxy::announce(None, None);
    }
}

#[test]
fn shares_and_deletes_through_the_paste_api() {
    let _env = SHARE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _saved = SavedEnv::take(&[PASTE_ENV]);
    let (url, served) =
        stub(r#"{"success":true,"id":"Ab12","url":"https://mclo.gs/Ab12","token":"t0k"}"#);
    std::env::set_var(PASTE_ENV, &url);
    let shared = share("[main/INFO]: hello\n").unwrap();
    assert_eq!(
        shared,
        Shared {
            url: "https://mclo.gs/Ab12".into(),
            id: "Ab12".into(),
            token: "t0k".into()
        }
    );
    let request = served.join().unwrap();
    assert!(request.starts_with("POST /log "), "{request}");
    assert!(
        request.ends_with(r#"{"content":"[main/INFO]: hello\n","source":"Horizon launcher"}"#),
        "{request}"
    );

    let (url, served) = stub(r#"{"success":true}"#);
    std::env::set_var(PASTE_ENV, &url);
    unshare(&shared).unwrap();
    let request = served.join().unwrap();
    assert!(request.starts_with("DELETE /log/Ab12 "), "{request}");
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer t0k"),
        "{request}"
    );

    let (url, _served) = stub(r#"{"success":false,"error":"Required field 'content' not found."}"#);
    std::env::set_var(PASTE_ENV, &url);
    assert_eq!(
        share("").unwrap_err(),
        "mclo.gs didn't take the log: Required field 'content' not found."
    );
    std::env::remove_var(PASTE_ENV);
}

#[test]
fn shares_and_deletes_through_the_players_proxy() {
    let _env = SHARE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _tls = crate::proxy::TLS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _proxy_off = ProxyOff;
    let _saved = SavedEnv::take(&["NO_PROXY", "no_proxy", PASTE_ENV]);
    let (proxy, served) =
        stub(r#"{"success":true,"id":"Ab12","url":"https://mclo.gs/Ab12","token":"t0k"}"#);
    crate::proxy::announce(Some(proxy), None);
    std::env::set_var(PASTE_ENV, "http://paste.invalid/1");

    let shared = share("[main/INFO]: hello\n").unwrap();
    let request = served.join().unwrap();
    let (delete_proxy, delete_served) = stub(r#"{"success":true}"#);
    crate::proxy::announce(Some(delete_proxy), None);
    let deleted = unshare(&shared);
    let delete_request = delete_served.join().unwrap();

    assert_eq!(shared.id, "Ab12");
    assert!(
        request.starts_with("POST http://paste.invalid/1/log "),
        "sharing does not use the proxy: {request}"
    );
    assert_eq!(deleted, Ok(()));
    assert!(
        delete_request.starts_with("DELETE http://paste.invalid/1/log/Ab12 "),
        "deleting does not use the proxy: {delete_request}"
    );
}

#[test]
fn an_invalid_proxy_cannot_fall_back_to_direct_log_sharing() {
    let _env = SHARE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _tls = crate::proxy::TLS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _proxy_off = ProxyOff;
    let _saved = SavedEnv::take(&["NO_PROXY", "no_proxy"]);
    crate::proxy::announce(Some("http://".into()), None);
    assert!(agent("https://paste.invalid/1/log").is_err());
}

#[test]
fn a_shared_log_holds_no_sign_in_token() {
    let jwt = "eyJraWQiOiI.eyJ4dWlkIjoi.c2lnbmF0dXJl";
    let log = format!(
        "(Session ID is token:{jwt}:069a79f4)\n\
         Setting user: token:abc123:069a79f4 ok\n\
         args: [--accessToken, --version] --accessToken abc123 --x\n\
         bare {jwt}\nThe next line stays.\n"
    );
    let shared = private(&log, None, &[]);
    assert!(
        !shared.contains("abc123") && !shared.contains("eyJ"),
        "{shared}"
    );
    assert!(
        shared.ends_with("--x\nbare <token>\nThe next line stays.\n"),
        "{shared}"
    );
}
