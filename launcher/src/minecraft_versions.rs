//! The versions of Minecraft: Java Edition a Java instance can play: Mojang's public version list
//! (`version_manifest_v2.json`, the one the official launcher reads), kept in the launcher's data
//! folder so the list still shows offline. It names each version and where its JSON is; the game's
//! files themselves are downloaded only for an account that owns the game (`mojang.rs`).

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// What kind of version it is, as Mojang lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Release,
    Snapshot,
    OldBeta,
    OldAlpha,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Version {
    pub id: String,
    pub kind: Kind,
    /// Its version JSON, and that file's sha1.
    pub url: String,
    pub sha1: String,
    /// When it came out (ISO 8601).
    pub released: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versions {
    pub latest_release: String,
    pub latest_snapshot: String,
    /// The newest first, as Mojang lists them.
    pub all: Vec<Version>,
}

impl Versions {
    pub fn parse(text: &str) -> Result<Versions, String> {
        // Borrowed straight out of `text`: the whole-list `serde_json::Value`
        // tree (a map node and key/value strings per field per entry) is
        // never built, so parsing ~800 entries allocates only the strings
        // the list retains. The readers below keep the old Value parser's
        // tolerance: an entry with a missing or non-string id/type/url/sha1
        // or an unknown kind is dropped, a missing or non-string
        // releaseTime (and a missing latest) reads as "".
        let raw: Manifest<'_> =
            serde_json::from_str(text).map_err(|e| format!("Mojang's version list: {e}"))?;
        let Some(borrowed) = raw.versions else {
            return Err("Mojang's version list has no versions".into());
        };
        let all = borrowed
            .into_iter()
            .map(|v| Version {
                id: v.id.into_owned(),
                kind: v.kind,
                url: v.url.into_owned(),
                sha1: v.sha1.into_owned(),
                released: v.released.into_owned(),
            })
            .collect();
        Ok(Versions {
            latest_release: raw.latest.release.into_owned(),
            latest_snapshot: raw.latest.snapshot.into_owned(),
            all,
        })
    }

    /// The version `name` names: an id (`1.21.4`), `latest` (the newest release) or
    /// `latest-snapshot`.
    pub fn find(&self, name: &str) -> Result<&Version, String> {
        let id = match name.trim() {
            "latest" | "release" => self.latest_release.as_str(),
            "latest-snapshot" | "snapshot" => self.latest_snapshot.as_str(),
            id => id,
        };
        self.all.iter().find(|v| v.id == id).ok_or_else(|| {
            format!("Minecraft has no version {name:?}. `horizon-launcher instance versions` lists them.")
        })
    }

    /// The versions of the kinds asked for, the newest first.
    pub fn of(&self, snapshots: bool, old: bool) -> impl Iterator<Item = &Version> {
        self.all.iter().filter(move |v| match v.kind {
            Kind::Release => true,
            Kind::Snapshot => snapshots,
            Kind::OldBeta | Kind::OldAlpha => old,
        })
    }
}

/// One version as borrowed from the manifest text (`""` when the manifest
/// has no string `releaseTime`).
struct BorrowedVersion<'a> {
    id: Cow<'a, str>,
    kind: Kind,
    url: Cow<'a, str>,
    sha1: Cow<'a, str>,
    released: Cow<'a, str>,
}

/// A JSON value read as a string: `Some` only when it is one, so a number,
/// bool, null, array or object in a string field reads as absent (and is
/// still consumed) instead of failing the whole list.
struct StrValue<'a>(Option<Cow<'a, str>>);

/// The non-string visits of the readers below: each yields the reader's
/// absent value (`$make`) instead of an error.
macro_rules! not_a_string {
    ($make:expr) => {
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok($make)
        }
        fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
            Ok($make)
        }
        not_a_scalar!($make);
    };
}

macro_rules! not_a_scalar {
    ($make:expr) => {
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok($make)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok($make)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok($make)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok($make)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok($make)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok($make)
        }
    };
}

impl<'de> Deserialize<'de> for StrValue<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrValue<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a string")
            }

            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                v: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(StrValue(Some(Cow::Borrowed(v))))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StrValue(Some(Cow::Owned(v.to_owned()))))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StrValue(Some(Cow::Owned(v))))
            }

            not_a_scalar!(StrValue(None));

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(StrValue(None))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                while access.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(StrValue(None))
            }
        }
        d.deserialize_any(V)
    }
}

/// An object key: borrowed from the text when it has no escapes, owned
/// otherwise, so keys never drive the parse onto the heap in the usual case.
struct MapKey<'a>(Cow<'a, str>);

impl<'de> Deserialize<'de> for MapKey<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MapKey<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object key")
            }

            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                v: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(MapKey(Cow::Borrowed(v)))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(MapKey(Cow::Owned(v.to_owned())))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(MapKey(Cow::Owned(v)))
            }
        }
        d.deserialize_any(V)
    }
}

/// One entry of `versions`: `None` when it is not an object with string
/// id/type/url/sha1 of a known kind. A repeated key keeps its last value.
struct Entry<'a>(Option<BorrowedVersion<'a>>);

impl<'de> Deserialize<'de> for Entry<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Entry<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a version entry")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut id: Option<Option<Cow<'de, str>>> = None;
                let mut kind: Option<Option<Cow<'de, str>>> = None;
                let mut url: Option<Option<Cow<'de, str>>> = None;
                let mut sha1: Option<Option<Cow<'de, str>>> = None;
                let mut released: Option<Option<Cow<'de, str>>> = None;
                while let Some(key) = access.next_key::<MapKey<'de>>()? {
                    match key.0.as_ref() {
                        "id" => id = Some(access.next_value::<StrValue<'de>>()?.0),
                        "type" => kind = Some(access.next_value::<StrValue<'de>>()?.0),
                        "url" => url = Some(access.next_value::<StrValue<'de>>()?.0),
                        "sha1" => sha1 = Some(access.next_value::<StrValue<'de>>()?.0),
                        "releaseTime" => released = Some(access.next_value::<StrValue<'de>>()?.0),
                        _ => {
                            access.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                let (Some(Some(id)), Some(Some(kind)), Some(Some(url)), Some(Some(sha1))) =
                    (id, kind, url, sha1)
                else {
                    return Ok(Entry(None));
                };
                let kind = match kind.as_ref() {
                    "release" => Kind::Release,
                    "snapshot" => Kind::Snapshot,
                    "old_beta" => Kind::OldBeta,
                    "old_alpha" => Kind::OldAlpha,
                    _ => return Ok(Entry(None)),
                };
                Ok(Entry(Some(BorrowedVersion {
                    id,
                    kind,
                    url,
                    sha1,
                    released: released.flatten().unwrap_or(Cow::Borrowed("")),
                })))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Entry(None))
            }

            not_a_string!(Entry(None));
        }
        d.deserialize_any(V)
    }
}

/// The `versions` array: `None` unless the value is an array.
struct EntrySeq<'a>(Option<Vec<BorrowedVersion<'a>>>);

impl<'de> Deserialize<'de> for EntrySeq<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = EntrySeq<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an array of versions")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut versions = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(entry) = seq.next_element::<Entry<'de>>()? {
                    if let Entry(Some(version)) = entry {
                        versions.push(version);
                    }
                }
                Ok(EntrySeq(Some(versions)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                while access.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(EntrySeq(None))
            }

            not_a_string!(EntrySeq(None));
        }
        d.deserialize_any(V)
    }
}

/// The `latest` object: a missing or non-string name reads as `""`.
struct Latest<'a> {
    release: Cow<'a, str>,
    snapshot: Cow<'a, str>,
}

impl<'a> Latest<'a> {
    fn blank() -> Self {
        Latest {
            release: Cow::Borrowed(""),
            snapshot: Cow::Borrowed(""),
        }
    }
}

impl<'de> Deserialize<'de> for Latest<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Latest<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("the latest versions")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut latest = Latest::blank();
                while let Some(key) = access.next_key::<MapKey<'de>>()? {
                    match key.0.as_ref() {
                        "release" => {
                            latest.release = access
                                .next_value::<StrValue<'de>>()?
                                .0
                                .unwrap_or(Cow::Borrowed(""))
                        }
                        "snapshot" => {
                            latest.snapshot = access
                                .next_value::<StrValue<'de>>()?
                                .0
                                .unwrap_or(Cow::Borrowed(""))
                        }
                        _ => {
                            access.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(latest)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Latest::blank())
            }

            not_a_string!(Latest::blank());
        }
        d.deserialize_any(V)
    }
}

/// The manifest object itself.
struct Manifest<'a> {
    latest: Latest<'a>,
    versions: Option<Vec<BorrowedVersion<'a>>>,
}

impl<'a> Manifest<'a> {
    fn empty() -> Self {
        Manifest {
            latest: Latest::blank(),
            versions: None,
        }
    }
}

impl<'de> Deserialize<'de> for Manifest<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Manifest<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("Mojang's version list")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut manifest = Manifest::empty();
                while let Some(key) = access.next_key::<MapKey<'de>>()? {
                    match key.0.as_ref() {
                        "latest" => manifest.latest = access.next_value::<Latest<'de>>()?,
                        "versions" => manifest.versions = access.next_value::<EntrySeq<'de>>()?.0,
                        _ => {
                            access.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(manifest)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Manifest::empty())
            }

            not_a_string!(Manifest::empty());
        }
        d.deserialize_any(V)
    }
}

fn cache() -> PathBuf {
    crate::backend::data_dir()
        .join("minecraft")
        .join("version_manifest_v2.json")
}

/// Mojang's list, fetched now and kept; the kept one when Mojang can't be reached.
pub fn load() -> Result<Versions, String> {
    load_with(&cache(), &|url| {
        String::from_utf8(crate::downloads::get_bytes(url)?).map_err(|e| e.to_string())
    })
}

fn load_with(
    cache: &Path,
    fetch: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Versions, String> {
    match fetch(MANIFEST).and_then(|text| Versions::parse(&text).map(|v| (v, text))) {
        Ok((versions, text)) => {
            // Beside the cache under a name only this publication owns, flush, rename:
            // a torn write must not take the good cached list with it (the offline
            // fallback reads the same file), and overlapping loads cannot truncate
            // each other's temp file.
            let _ = (|| -> std::io::Result<()> {
                use std::io::Write;
                let dir = cache.parent().unwrap();
                fs::create_dir_all(dir)?;
                let mut temp = tempfile::Builder::new()
                    .prefix("version_manifest_v2.json.tmp-")
                    .tempfile_in(dir)?;
                temp.write_all(text.as_bytes())?;
                temp.as_file().sync_all()?;
                temp.persist(cache).map_err(|e| e.error)?;
                Ok(())
            })();
            Ok(versions)
        }
        Err(e) => fs::read_to_string(cache)
            .map_err(|_| format!("Mojang's version list could not be fetched: {e}"))
            .and_then(|text| Versions::parse(&text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{
      "latest": {"release": "1.21.4", "snapshot": "25w02a"},
      "versions": [
        {"id": "25w02a", "type": "snapshot", "url": "https://piston-meta.mojang.com/v1/packages/a/25w02a.json", "sha1": "a", "releaseTime": "2025-01-08T12:00:00+00:00"},
        {"id": "1.21.4", "type": "release", "url": "https://piston-meta.mojang.com/v1/packages/b/1.21.4.json", "sha1": "b", "releaseTime": "2024-12-03T10:12:57+00:00"},
        {"id": "b1.7.3", "type": "old_beta", "url": "https://piston-meta.mojang.com/v1/packages/c/b1.7.3.json", "sha1": "c", "releaseTime": "2011-07-07T22:00:00+00:00"},
        {"id": "x", "type": "experiment", "url": "u", "sha1": "d"}
      ]
    }"#;

    #[test]
    fn the_list_names_each_version_and_the_latest_ones() {
        let v = Versions::parse(LIST).unwrap();
        assert_eq!(v.all.len(), 3, "unknown kinds are left out");
        assert_eq!(v.find("latest").unwrap().id, "1.21.4");
        assert_eq!(v.find("latest-snapshot").unwrap().kind, Kind::Snapshot);
        assert_eq!(v.find("b1.7.3").unwrap().sha1, "c");
        assert!(v.find("1.99").unwrap_err().contains("no version \"1.99\""));
        let ids = |s, o| v.of(s, o).map(|v| v.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(false, false), ["1.21.4"]);
        assert_eq!(ids(true, true), ["25w02a", "1.21.4", "b1.7.3"]);
    }

    #[test]
    fn parse_drops_malformed_entries_and_tolerates_missing_fields() {
        let text = r#"{"versions": [
          {"id": "ok", "type": "release", "url": "u", "sha1": "s"},
          {"id": "notime", "type": "snapshot", "url": "u", "sha1": "s", "releaseTime": 7},
          {"id": 7, "type": "release", "url": "u", "sha1": "s"},
          {"id": "nourl", "type": "release", "sha1": "s"},
          {"id": "badkind", "type": 7, "url": "u", "sha1": "s"},
          42,
          {"id": "ok", "type": "release", "url": "u2", "sha1": "s2", "releaseTime": "2025-01-01T00:00:00+00:00", "id": "last"}
        ]}"#;
        let v = Versions::parse(text).unwrap();
        assert_eq!(v.latest_release, "");
        assert_eq!(v.latest_snapshot, "");
        let ids: Vec<&str> = v.all.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["ok", "notime", "last"], "last repeated key wins");
        assert_eq!(v.all[0].released, "");
        assert_eq!(v.all[1].released, "", "non-string releaseTime reads empty");
        assert_eq!(
            Versions::parse("{}").unwrap_err(),
            "Mojang's version list has no versions"
        );
        assert_eq!(
            Versions::parse(r#"{"versions": {}}"#).unwrap_err(),
            "Mojang's version list has no versions"
        );
        assert!(Versions::parse("{")
            .unwrap_err()
            .starts_with("Mojang's version list: "));
    }

    #[test]
    fn the_kept_list_shows_offline() {
        let dir = std::env::temp_dir().join(format!("horizon-mc-versions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = dir.join("minecraft/version_manifest_v2.json");
        let offline = |_: &str| -> Result<String, String> { Err("no network".into()) };
        assert!(load_with(&cache, &offline)
            .unwrap_err()
            .contains("could not be fetched: no network"));
        let online = |url: &str| -> Result<String, String> {
            assert_eq!(url, MANIFEST);
            Ok(LIST.into())
        };
        assert_eq!(load_with(&cache, &online).unwrap().latest_release, "1.21.4");
        let leftovers: Vec<String> = fs::read_dir(cache.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("version_manifest_v2.json.tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "published by rename, no temp file left: {leftovers:?}"
        );
        assert_eq!(load_with(&cache, &offline).unwrap().all.len(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }
}
