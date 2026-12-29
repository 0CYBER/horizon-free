//! Modrinth backend for the in-game resource pack browser, plugged into the engine's
//! source-agnostic `horizon_platform::pack_browser` hook by `horizon-official`.
#![forbid(unsafe_code)]

use horizon_addresses::MODRINTH_API;
use horizon_modrinth as modrinth;
use horizon_platform::pack_browser::{DownloadedPack, Filter, Hit, Provider};
use sha1::{Digest, Sha1};
use std::collections::BTreeSet;
use std::sync::LazyLock;
use std::time::Duration;

/// Modrinth asks every client to name itself.
const AGENT: &str = concat!(
    "horizon-rust/horizon/",
    env!("CARGO_PKG_VERSION"),
    " (in-game resource pack browser)"
);

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(60);
const PACK_TIMEOUT: Duration = Duration::from_secs(900);

/// The most JSON one lookup reads. A search asks for [`LIMIT`] hits and a project is one
/// object, but resolving a download can fall back to listing every version of a pack, so
/// this leaves ample room for that while bounding what a broken or hostile endpoint can
/// make the game hold in memory. (ureq's `into_string` caps silently at 10 MiB; the bound
/// belongs here, where the payloads are known.)
const MAX_JSON_BYTES: usize = 16 << 20;

/// ureq checks HTTPS on every redirect. The request deadline covers the response body too.
static CLIENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::AgentBuilder::new()
        .user_agent(AGENT)
        .https_only(true)
        .timeout_connect(Duration::from_secs(15))
        .timeout(LOOKUP_TIMEOUT)
        .build()
});

/// Hits one search asks for. The list shows them all; Modrinth's own cap is 100.
pub const LIMIT: usize = 20;

/// The filters the sidebar offers: the label's translation key, and the Modrinth facet it adds.
/// Facets of one group are OR-ed, groups AND-ed.
pub const FILTERS: [Filter; 6] = [
    Filter {
        label_key: "horizon.pack.filter.realistic",
        group: "categories",
        value: "realistic",
    },
    Filter {
        label_key: "horizon.pack.filter.simplistic",
        group: "categories",
        value: "simplistic",
    },
    Filter {
        label_key: "horizon.pack.filter.vanillaLike",
        group: "categories",
        value: "vanilla-like",
    },
    Filter {
        label_key: "horizon.pack.filter.x16",
        group: "resolutions",
        value: "16x",
    },
    Filter {
        label_key: "horizon.pack.filter.x32",
        group: "resolutions",
        value: "32x",
    },
    Filter {
        label_key: "horizon.pack.filter.x64",
        group: "resolutions",
        value: "64x",
    },
];

/// The official build's Modrinth-backed resource pack browser provider.
pub static PROVIDER: ModrinthPackBrowser = ModrinthPackBrowser;

pub struct ModrinthPackBrowser;

impl Provider for ModrinthPackBrowser {
    fn limit(&self) -> usize {
        LIMIT
    }

    fn filters(&self) -> &'static [Filter] {
        &FILTERS
    }

    fn search(&self, query: &str, chosen: &BTreeSet<usize>) -> Result<Vec<Hit>, String> {
        find(MODRINTH_API, query, chosen, get_found)
    }

    fn fetch_icon(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        get_bytes(url, max_bytes, LOOKUP_TIMEOUT)
    }

    fn download(
        &self,
        id: &str,
        game_version: &str,
        max_bytes: usize,
    ) -> Result<DownloadedPack, String> {
        let file = modrinth::resolve_version_file(
            MODRINTH_API,
            id,
            game_version,
            compatible_fallback_versions(game_version),
            get_text,
        )?;
        let bytes = get_bytes(&file.url, max_bytes, PACK_TIMEOUT)?;
        if let Some(expected) = &file.sha1 {
            let found = sha1_hex(&bytes);
            if !found.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "the download did not match its checksum ({found} for {expected})"
                ));
            }
        }
        Ok(DownloadedPack {
            filename: file.filename,
            bytes,
        })
    }
}

/// The search URL for `query` with the chosen filters (indices into [`FILTERS`]), restricted to
/// resource packs.
pub fn search_url(api: &str, query: &str, chosen: &BTreeSet<usize>) -> String {
    let selected: Vec<(&str, &str)> = chosen
        .iter()
        .filter_map(|&i| FILTERS.get(i))
        .map(|f| (f.group, f.value))
        .collect();
    let facets = modrinth::resourcepack_facets(&selected);
    modrinth::search_url(api, &facets, "relevance", 0, LIMIT, query)
}

fn parse_search(body: &str) -> Result<Vec<Hit>, String> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let (hits, _) = modrinth::parse_search_hits(&value)?;
    Ok(hits
        .iter()
        .filter_map(modrinth::parse_search_hit)
        .filter_map(|hit| {
            Some(Hit {
                id: hit.id,
                title: hit.title?,
                author: hit.author,
                description: hit.description,
                downloads: hit.downloads,
                icon_url: hit.icon_url.unwrap_or_default(),
            })
        })
        .collect())
}

fn parse_project(body: &str) -> Result<Vec<Hit>, String> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let Some(project) = modrinth::parse_project(&value) else {
        return Ok(Vec::new());
    };
    if project.project_type.as_deref() != Some("resourcepack") {
        return Ok(Vec::new());
    }
    let Some(title) = project.title else {
        return Ok(Vec::new());
    };
    Ok(vec![Hit {
        id: project.id,
        title,
        author: String::new(),
        description: project.description,
        downloads: project.downloads,
        icon_url: project.icon_url.unwrap_or_default(),
    }])
}

/// The hits for `query`: the one project `#slug`/`#id` names, none when Modrinth has no such
/// project, or a search's.
fn find(
    api: &str,
    query: &str,
    chosen: &BTreeSet<usize>,
    fetch: impl FnOnce(&str) -> Result<Option<String>, String>,
) -> Result<Vec<Hit>, String> {
    match modrinth::parse_named(query) {
        Some(name) => fetch(&modrinth::project_url(api, name))?
            .map_or(Ok(Vec::new()), |body| parse_project(&body)),
        None => {
            let body = fetch(&search_url(api, query, chosen))?.ok_or("Modrinth has no search")?;
            parse_search(&body)
        }
    }
}

fn compatible_fallback_versions(game_version: &str) -> &'static [&'static str] {
    match game_version {
        "26.4.1" => &["26.4", "26.3", "26.2", "26.1", "26.0"],
        "26.4" => &["26.3", "26.2", "26.1", "26.0"],
        _ => &[],
    }
}

/// Only HTTPS: a reply names the URLs fetched next (icons, files), and a plain `http://` one could
/// point anywhere unencrypted, the player's own network included.
fn https_only(url: &str) -> Result<(), String> {
    if url.starts_with("https://") {
        Ok(())
    } else {
        Err(format!("{url} is not an https address"))
    }
}

fn get_text(url: &str) -> Result<String, String> {
    get_found(url)?.ok_or_else(|| format!("{url}: status code 404"))
}

/// The text at `url`, `None` when there is nothing there (404).
fn get_found(url: &str) -> Result<Option<String>, String> {
    match CLIENT.get(url).call() {
        Ok(response) => read_text(response.into_reader(), url, MAX_JSON_BYTES).map(Some),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn get_bytes(url: &str, max: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    https_only(url)?;
    let response = CLIENT
        .get(url)
        .timeout(timeout)
        .call()
        .map_err(|e| e.to_string())?;
    read_capped(response.into_reader(), url, max)
}

/// At most `max` bytes from `reader`; one byte more is an error, never a truncation.
fn read_capped(reader: impl std::io::Read, url: &str, max: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut body = Vec::new();
    reader
        .take(max as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() > max {
        return Err(format!("{url} is larger than {max} bytes"));
    }
    Ok(body)
}

/// [`read_capped`] decoded as UTF-8, lossily as `into_string` did: a stray bad byte in a
/// description must not fail the whole lookup (the JSON parser still judges the result).
fn read_text(reader: impl std::io::Read, url: &str, max: usize) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&read_capped(reader, url, max)?).into_owned())
}

fn sha1_hex(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_API: &str = "https://modrinth.example/v2";

    #[test]
    fn sha1_matches_the_published_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(
            sha1_hex(&b"a".repeat(1000)),
            "291e9a6c66994949b57ba5e650361e98fc36b1ba"
        );
    }

    #[test]
    fn search_asks_only_for_resource_packs() {
        let none = BTreeSet::new();
        let url = search_url(TEST_API, "blue", &none);
        assert!(url.starts_with(&format!("{TEST_API}/search?")));
        assert!(url.contains("project_type%3Aresourcepack"));
        assert!(url.ends_with("query=blue"));
        assert!(search_url(TEST_API, "a&b=c", &none).ends_with("query=a%26b%3Dc"));
    }

    #[test]
    fn filters_of_one_group_widen_and_groups_narrow() {
        let chosen = |v: &[usize]| v.iter().copied().collect();
        let both: BTreeSet<usize> = chosen(&[3, 4]);
        assert!(search_url(TEST_API, "", &both).contains(&modrinth::encode(
            r#"[["project_type:resourcepack"],["resolutions:16x","resolutions:32x"]]"#
        )));
        let mixed: BTreeSet<usize> = chosen(&[0, 3]);
        assert!(search_url(TEST_API, "", &mixed).contains(&modrinth::encode(
            r#"[["project_type:resourcepack"],["categories:realistic"],["resolutions:16x"]]"#
        )));
        let silly: BTreeSet<usize> = chosen(&[99]);
        assert!(
            search_url(TEST_API, "", &silly)
                .contains(&modrinth::encode(r#"[["project_type:resourcepack"]]"#))
        );
    }

    #[test]
    fn a_hash_asks_for_one_project() {
        let none = BTreeSet::new();
        let pack = r#"{"id":"oKsOeGEg","slug":"pvc-plus","project_type":"resourcepack",
            "status":"unlisted","title":"PVC+","description":"d","downloads":123}"#;
        for (query, name) in [("#pvc-plus", "pvc-plus"), (" # oKsOeGEg ", "oKsOeGEg")] {
            let hits = find(TEST_API, query, &none, |url| {
                assert_eq!(url, format!("{TEST_API}/project/{name}"));
                Ok(Some(pack.into()))
            });
            assert_eq!(hits.unwrap()[0].id, "oKsOeGEg");
        }
        let _ = find(TEST_API, "#../search?a", &none, |url| {
            assert!(url.ends_with("/project/..%2Fsearch%3Fa"), "{url}");
            Ok(None)
        });
        let a_mod = pack.replace("resourcepack", "mod");
        assert_eq!(
            find(TEST_API, "#x", &none, |_| Ok(Some(a_mod))),
            Ok(Vec::new())
        );
        assert_eq!(find(TEST_API, "#x", &none, |_| Ok(None)), Ok(Vec::new()));
        assert!(find(TEST_API, "#x", &none, |_| Err("status code 429".into())).is_err());
        for query in ["#", " # ", "pvc-plus"] {
            let hits = find(TEST_API, query, &none, |url| {
                assert!(url.contains("/search?"), "{url}");
                Ok(Some(r#"{"hits":[]}"#.into()))
            });
            assert_eq!(hits, Ok(Vec::new()));
        }
    }

    #[test]
    fn search_hits_are_read_and_incomplete_ones_left_out() {
        let body = r#"{"hits":[
            {"project_id":"aa","title":"Blue","author":"someone","description":"d","downloads":12},
            {"title":"no id"},
            {"project_id":"bb","title":"Bare"}
        ]}"#;
        let hits = parse_search(body).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, "aa");
        assert_eq!(hits[0].downloads, 12);
        assert_eq!(hits[1].id, "bb");
        assert_eq!(hits[1].author, "");
        assert_eq!(hits[1].downloads, 0);
        assert!(parse_search("not json").is_err());
        assert!(parse_search(r#"{"total":0}"#).is_err());
    }

    #[test]
    fn json_text_is_capped_not_truncated() {
        let url = "https://modrinth.example/v2/search";
        assert_eq!(read_text(&b"{}"[..], url, 5).unwrap(), "{}");
        assert_eq!(read_text(&b"12345"[..], url, 5).unwrap(), "12345");
        let error = read_text(&b"123456"[..], url, 5).unwrap_err();
        assert!(error.contains("larger than 5 bytes"), "{error}");
        // Invalid UTF-8 is replaced, as `into_string` did, not an error.
        assert_eq!(read_text(&b"a\xffb"[..], url, 5).unwrap(), "a\u{fffd}b");
    }

    #[test]
    fn refuses_plain_http_urls() {
        assert!(https_only("https://cdn.example/pack.zip").is_ok());
        assert!(https_only("http://cdn.example/pack.zip").is_err());

        // Port zero keeps a regression from reaching a service.
        let error = get_found("http://127.0.0.1:0/").unwrap_err();
        assert!(error.to_ascii_lowercase().contains("https"), "{error}");
    }
}
