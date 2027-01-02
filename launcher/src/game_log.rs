//! The game's log as the console shows it, and sharing it.
//!
//! Sharing uploads the log to mclo.gs, and only when the player asks (a click, or `logs share`).
//! mclo.gs is a paste service made for Minecraft logs by Aternos: no account, links expire after
//! 90 days unread, and the uploader gets a token that deletes the paste. Before anything leaves
//! the computer, [`private`] takes out the player's home folder, their user name and their
//! account names.
use std::borrow::Cow;
use std::path::Path;

/// mclo.gs's API; `HORIZON_LAUNCHER_PASTE_URL` points it elsewhere for tests.
const API: &str = "https://api.mclo.gs/1";
const PASTE_ENV: &str = "HORIZON_LAUNCHER_PASTE_URL";
/// mclo.gs keeps at most 25,000 lines and 10 MiB: the end of a longer log is sent.
const MAX_LINES: usize = 25_000;
const MAX_BYTES: usize = 10 << 20;

fn api() -> String {
    std::env::var(PASTE_ENV)
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| API.into())
}

/// Whether a console line matches the search: every word, in any case.
pub fn matches(line: &str, search: &str) -> bool {
    let mut words = search.split_whitespace();
    let Some(first) = words.next() else {
        return true;
    };
    // ASCII is the common case (game logs, typed searches) and `to_lowercase` on ASCII is
    // ASCII lowercasing, so a byte-wise case-insensitive search is the same test with no
    // allocation per line. Anything else takes the general Unicode path.
    if line.is_ascii() && search.is_ascii() {
        return contains_ascii_ci(line.as_bytes(), first.as_bytes())
            && words.all(|w| contains_ascii_ci(line.as_bytes(), w.as_bytes()));
    }
    let line = line.to_lowercase();
    line.contains(&first.to_lowercase()) && words.all(|w| line.contains(&w.to_lowercase()))
}

/// Whether `haystack` contains `needle`, ASCII case aside. `needle` is a search word, never
/// empty.
///
/// The Two-Way algorithm (Crochemore & Perrin, 1991) over ASCII-lowercased bytes:
/// O(haystack + needle) time and O(1) extra space for every needle length, so the ASCII
/// path never allocates, however long the search word is (a window scan is
/// O(haystack * needle) when every window almost matches). It splits the needle at a
/// critical factorization into a left and a right half, scans for the right half first,
/// and shifts by amounts justified by that factorization's period; the short-period case
/// also remembers how much of the needle the last shift already matched. A 64-bit
/// fingerprint of the needle's bytes skips windows whose last byte cannot occur in the
/// needle at all. All comparisons are case-insensitive on the underlying bytes, which is
/// an equivalence relation, so the algorithm behaves exactly as it would on lowercased
/// copies of both inputs.
fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    if needle.len() == 1 {
        return haystack.iter().any(|&b| b.eq_ignore_ascii_case(&needle[0]));
    }
    // Preprocess: the later of the two maximal-suffix cuts is a critical factorization.
    let (crit_false, period_false) = maximal_suffix_ascii_ci(needle, false);
    let (crit_true, period_true) = maximal_suffix_ascii_ci(needle, true);
    let (crit_pos, candidate_period) = if crit_false > crit_true {
        (crit_false, period_false)
    } else {
        (crit_true, period_true)
    };
    // Short period (exact) when the left half repeats inside the right half's first
    // period; otherwise only a lower bound on the period is known and the search keeps
    // no memory between windows.
    let short_period = candidate_period + crit_pos <= needle.len()
        && needle[..crit_pos]
            .eq_ignore_ascii_case(&needle[candidate_period..candidate_period + crit_pos]);
    let (period, byteset) = if short_period {
        (
            candidate_period,
            byteset_ascii_ci(&needle[..candidate_period]),
        )
    } else {
        (
            crit_pos.max(needle.len() - crit_pos) + 1,
            byteset_ascii_ci(needle),
        )
    };
    let mut position = 0usize;
    // Index into the needle before which the previous window already matched; only the
    // short-period case uses it.
    let mut memory = 0usize;
    'search: loop {
        if position + needle.len() > haystack.len() {
            return false;
        }
        let tail = haystack[position + needle.len() - 1];
        if !byteset_contains_ascii_ci(byteset, tail) {
            position += needle.len();
            if short_period {
                memory = 0;
            }
            continue 'search;
        }
        // The right half, left to right.
        let start = if short_period {
            crit_pos.max(memory)
        } else {
            crit_pos
        };
        for i in start..needle.len() {
            if !haystack[position + i].eq_ignore_ascii_case(&needle[i]) {
                position += i - crit_pos + 1;
                if short_period {
                    memory = 0;
                }
                continue 'search;
            }
        }
        // The left half, right to left.
        let start = if short_period { memory } else { 0 };
        for i in (start..crit_pos).rev() {
            if !haystack[position + i].eq_ignore_ascii_case(&needle[i]) {
                position += period;
                if short_period {
                    memory = needle.len() - period;
                }
                continue 'search;
            }
        }
        return true;
    }
}

#[inline]
fn lower_ascii(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

/// A 64-bit fingerprint: bit `lower(b) & 63` is set for every byte `b` in `bytes`. Lossy
/// (bytes sharing those six bits collide), so it can only decline to skip a window, never
/// skip one that could match.
fn byteset_ascii_ci(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0u64, |a, &b| (1u64 << (lower_ascii(b) & 0x3f)) | a)
}

#[inline]
fn byteset_contains_ascii_ci(byteset: u64, byte: u8) -> bool {
    (byteset >> (lower_ascii(byte) & 0x3f)) & 1 != 0
}

/// The maximal suffix of `arr` under ASCII-lowercased byte order (`order_greater` picks
/// the reversed order; both are needed, and the later cut wins). Returns the suffix's
/// starting index and its period. Runs in O(arr.len()) with O(1) extra space.
fn maximal_suffix_ascii_ci(arr: &[u8], order_greater: bool) -> (usize, usize) {
    use std::cmp::Ordering;
    let mut left = 0usize;
    let mut right = 1usize;
    let mut offset = 0usize;
    let mut period = 1usize;
    while let Some(&a) = arr.get(right + offset) {
        // `left` is inbounds whenever `right` is, because `left < right`.
        let ord = lower_ascii(a).cmp(&lower_ascii(arr[left + offset]));
        if (ord == Ordering::Less && !order_greater) || (ord == Ordering::Greater && order_greater)
        {
            // This suffix is smaller: skip past everything compared so far.
            right += offset + 1;
            offset = 0;
            period = right - left;
        } else if ord == Ordering::Equal {
            // Advance through a repetition of the current period.
            if offset + 1 == period {
                right += offset + 1;
                offset = 0;
            } else {
                offset += 1;
            }
        } else {
            // This suffix is larger: it becomes the candidate.
            left = right;
            right += 1;
            offset = 0;
            period = 1;
        }
    }
    (left, period)
}

/// The names to take out of a log: the account names and offline names, the offline player
/// name kept in each game folder (`horizon-player.txt`), and the computer's user name.
pub fn names(homes: &[&Path]) -> Vec<String> {
    let accounts = crate::account::Accounts::load();
    let mut names: Vec<String> = accounts.accounts.into_iter().map(|a| a.name).collect();
    names.extend(accounts.offline);
    for home in homes {
        if let Ok(name) = std::fs::read_to_string(home.join("horizon-player.txt")) {
            names.push(name.trim().to_string());
        }
    }
    for var in ["USER", "USERNAME"] {
        if let Ok(user) = std::env::var(var) {
            names.push(user);
        }
    }
    if let Some(user) =
        dirs::home_dir().and_then(|h| h.file_name().map(|n| n.to_string_lossy().into_owned()))
    {
        names.push(user);
    }
    names.retain(|n| !n.is_empty());
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    names.dedup();
    names
}

/// The log without the home folder (`~` instead, with either slash) and without `names` (each
/// becomes `<player>`), as whole words in any case.
pub fn private(text: &str, home: Option<&Path>, names: &[String]) -> String {
    // Borrowed until something actually changes: a name that never occurs in the log must
    // not cost a copy of the whole log per name.
    // Tokens first: replacing the home folder or a name could take away what marks one.
    let mut out = without_tokens(Cow::Borrowed(text));
    if let Some(home) = home
        .map(|h| h.to_string_lossy().into_owned())
        .filter(|h| h.len() > 1)
    {
        out = replace_all(out, &home, "~");
        out = replace_all(out, &home.replace('\\', "/"), "~");
        out = replace_all(out, &home.replace('/', "\\"), "~");
    }
    for name in names {
        out = replace_word(out, name, "<player>");
    }
    out.into_owned()
}

/// The log without sign-in tokens: what old versions write after `Session ID is`, any
/// `token:…` session, what follows `--accessToken`, and any JSON Web Token.
fn without_tokens(text: Cow<'_, str>) -> Cow<'_, str> {
    const HIDDEN: &str = "<token>";
    if !["Session ID is", "token:", "--accessToken", "eyJ"]
        .iter()
        .any(|mark| text.contains(mark))
    {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut secret_next = false;
    for line in text.split_inclusive('\n') {
        let end = &line[line.trim_end_matches(['\r', '\n']).len()..];
        if let Some(at) = line.find("Session ID is") {
            out += &line[..at];
            out += "Session ID is ";
            out += HIDDEN;
            out += end;
            continue;
        }
        for piece in
            line.split_inclusive([' ', '\t', '\r', '\n', ',', '(', ')', '[', ']', '"', '\''])
        {
            let word =
                piece.trim_end_matches([' ', '\t', '\r', '\n', ',', '(', ')', '[', ']', '"', '\'']);
            let tail = &piece[word.len()..];
            if word.is_empty() {
                out += tail;
                continue;
            }
            let jwt = word
                .find("eyJ")
                .is_some_and(|at| word[at..].matches('.').count() >= 2);
            if secret_next || jwt || word.starts_with("token:") {
                out += HIDDEN;
            } else {
                out += word;
            }
            out += tail;
            secret_next = word == "--accessToken";
        }
    }
    Cow::Owned(out)
}

/// `text.replace(from, to)`, borrowing `text` unchanged when `from` never occurs in it.
fn replace_all<'a>(text: Cow<'a, str>, from: &str, to: &str) -> Cow<'a, str> {
    if from.is_empty() || !text.contains(from) {
        text
    } else {
        Cow::Owned(text.replace(from, to))
    }
}

/// Replaces `word` (any case) where it isn't part of a longer name.
fn replace_word<'a>(text: Cow<'a, str>, word: &str, with: &str) -> Cow<'a, str> {
    if word.is_empty() {
        return text;
    }
    // ASCII fast path, as in [`matches`]: the same scan on bytes (see
    // [`replace_word_ascii`]), with no copies of the text until a whole-word match is found.
    if text.is_ascii() && word.is_ascii() {
        return replace_word_ascii(text, word.as_bytes(), with);
    }
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut out: Option<String> = None;
    let mut at = 0;
    let mut pos = 0;
    while pos < text.len() {
        // Each character is compared in any case in place, so a character
        // whose case mapping changes its byte length (rare scripts) never
        // shifts the offsets the way a lowercased copy would.
        match matches_at(&text, pos, word) {
            Some(end)
                if !part(text[..pos].chars().next_back()) && !part(text[end..].chars().next()) =>
            {
                match &mut out {
                    Some(s) => {
                        s.push_str(&text[at..pos]);
                        s.push_str(with);
                    }
                    None => {
                        let mut s = String::with_capacity(text.len());
                        s.push_str(&text[..pos]);
                        s.push_str(with);
                        out = Some(s);
                    }
                }
                at = end;
                pos = end;
            }
            _ => {
                pos += text[pos..].chars().next().unwrap().len_utf8();
            }
        }
    }
    match out {
        Some(mut s) => {
            s.push_str(&text[at..]);
            Cow::Owned(s)
        }
        None => text,
    }
}

/// Where `word` ends when it starts at byte `at` of `text`, each character compared in any case.
fn matches_at(text: &str, at: usize, word: &str) -> Option<usize> {
    let mut hay = text[at..].chars();
    let mut end = at;
    for w in word.chars() {
        let h = hay.next()?;
        if h != w && !h.to_lowercase().eq(w.to_lowercase()) {
            return None;
        }
        end += h.len_utf8();
    }
    Some(end)
}

/// [`replace_word`] for ASCII text and word: the same scan on bytes, borrowing `text`
/// unchanged when there is no whole-word match.
fn replace_word_ascii<'a>(text: Cow<'a, str>, word: &[u8], with: &str) -> Cow<'a, str> {
    let part = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let replaced: Option<String> = {
        let bytes = text.as_bytes();
        let mut out: Option<String> = None;
        let mut at = 0;
        let mut pos = 0;
        while pos + word.len() <= bytes.len() {
            let end = pos + word.len();
            let whole = bytes[pos..end].eq_ignore_ascii_case(word)
                && (pos == 0 || !part(bytes[pos - 1]))
                && (end == bytes.len() || !part(bytes[end]));
            if whole {
                match &mut out {
                    Some(s) => {
                        s.push_str(&text[at..pos]);
                        s.push_str(with);
                    }
                    None => {
                        let mut s = String::with_capacity(text.len());
                        s.push_str(&text[..pos]);
                        s.push_str(with);
                        out = Some(s);
                    }
                }
                at = end;
                pos = end;
            } else {
                // Not a whole-word match here: step one byte, so a whole-word
                // match overlapping this one is still found.
                pos += 1;
            }
        }
        out.map(|mut s| {
            s.push_str(&text[at..]);
            s
        })
    };
    match replaced {
        Some(s) => Cow::Owned(s),
        None => text,
    }
}

/// The end of the log that fits what mclo.gs keeps.
pub fn fit(text: &str) -> &str {
    let mut start = 0;
    let lines: Vec<usize> = text.match_indices('\n').map(|(i, _)| i + 1).collect();
    // A final line without a newline counts as a line too.
    let count = lines.len() + usize::from(!text.is_empty() && !text.ends_with('\n'));
    if count > MAX_LINES {
        start = lines[count - MAX_LINES - 1];
    }
    while text.len() - start > MAX_BYTES {
        match text[start..].find('\n') {
            Some(i) if start + i + 1 < text.len() => start += i + 1,
            // One line longer than the byte cap (with or without a terminal newline):
            // keep its last MAX_BYTES, starting at the next character boundary.
            _ => {
                start = text.len() - MAX_BYTES;
                while !text.is_char_boundary(start) {
                    start += 1;
                }
                break;
            }
        }
    }
    &text[start..]
}

/// A shared log: its page, and what deletes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shared {
    pub url: String,
    pub id: String,
    pub token: String,
}

/// How long a DNS lookup may take before sharing or deleting fails instead of waiting forever.
const DNS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

struct Lookup {
    netloc: String,
    reply: std::sync::mpsc::Sender<std::io::Result<Vec<std::net::SocketAddr>>>,
}

/// Resolves on one background thread, so a stalled lookup cannot hold a request past
/// [`DNS_TIMEOUT`] and repeated attempts wait on the same worker instead of piling up threads.
fn lookup(netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    use std::sync::mpsc::Sender;
    use std::sync::OnceLock;
    static WORKER: OnceLock<Sender<Lookup>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::channel::<Lookup>();
        std::thread::Builder::new()
            .name("mclo-dns".into())
            .spawn(move || {
                while let Ok(Lookup { netloc, reply }) = receive.recv() {
                    let found = netloc
                        .to_socket_addrs()
                        .map(|addresses| addresses.collect::<Vec<_>>());
                    let _ = reply.send(found);
                }
            })
            .expect("DNS worker thread");
        send
    });
    let (reply, answer) = std::sync::mpsc::channel();
    worker
        .send(Lookup {
            netloc: netloc.to_owned(),
            reply,
        })
        .map_err(|_| std::io::Error::other("DNS worker is gone"))?;
    answer
        .recv_timeout(DNS_TIMEOUT)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "DNS lookup timed out"))?
}

/// The agent for mclo.gs: the launcher's user agent, the player's proxy, and timeouts, so a host
/// that stops answering cannot leave the window on "Sharing…".
fn agent(url: &str) -> Result<ureq::Agent, String> {
    let mut builder = ureq::AgentBuilder::new()
        .user_agent(&format!("horizon-launcher/{}", crate::backend::VERSION))
        .resolver(lookup)
        .redirects(0)
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60));
    // A configured but unusable proxy must never turn a private upload into a direct request.
    if let Some(spec) = crate::proxy::spec_for(url) {
        if let Some(reason) = crate::proxy::refuse(&spec) {
            return Err(reason);
        }
        let proxy = horizon_port_pack::net::parse(&spec).expect("validated proxy");
        builder = builder.proxy(proxy);
    }
    Ok(crate::proxy::tls_config(builder).build())
}

/// Uploads `text` (already [`private`]) and returns its link.
pub fn share(text: &str) -> Result<Shared, String> {
    let body = serde_json::json!({ "content": fit(text), "source": "Horizon launcher" });
    let url = format!("{}/log", api());
    let answer: serde_json::Value = agent(&url)?
        .post(&url)
        .send_json(body)
        .map_err(|e| format!("mclo.gs didn't take the log: {e}"))?
        .into_json()
        .map_err(|e| format!("mclo.gs answered something unexpected: {e}"))?;
    let field = |k: &str| answer[k].as_str().map(str::to_string);
    match (
        answer["success"].as_bool(),
        field("url"),
        field("id"),
        field("token"),
    ) {
        (Some(true), Some(url), Some(id), Some(token)) => Ok(Shared { url, id, token }),
        _ => Err(format!(
            "mclo.gs didn't take the log: {}",
            field("error").unwrap_or_else(|| "no reason given".into())
        )),
    }
}

/// Deletes a log shared from here.
pub fn unshare(shared: &Shared) -> Result<(), String> {
    let url = format!("{}/log/{}", api(), shared.id);
    let response = agent(&url)?
        .delete(&url)
        .set("Authorization", &format!("Bearer {}", shared.token))
        .call()
        .map_err(|e| format!("mclo.gs didn't delete it: {e}"))?;
    if !(200..300).contains(&response.status()) {
        return Err(crate::i18n::tr("The log service did not confirm deletion.").into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "game_log/tests.rs"]
mod tests;
