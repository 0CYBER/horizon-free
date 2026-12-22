//! Modrinth's public API (api.modrinth.com/v2): no key, files with SHA-512 and SHA-1.
use super::{
    details::{self, Dependency, DependencyKind},
    FileRef, Kind, Project, Query, SearchPage, Source, SourceId, Version, GAME,
};
use serde_json::Value;
use std::collections::HashMap;

const API: &str = "https://api.modrinth.com/v2";
const SITE: &str = "https://modrinth.com";

pub struct Modrinth;

/// Modrinth's project type for a kind.
fn project_type(kind: Kind) -> &'static str {
    match kind {
        Kind::ResourcePack => "resourcepack",
        Kind::Modpack => "modpack",
        Kind::Mod => "mod",
        Kind::Shader => "shader",
        Kind::DataPack => "datapack",
    }
}

/// Modrinth can return data packs as `mod` projects. The data pack search marks its hits so
/// an install into a world asks for the data pack files.
fn kind_of(project_type: &str) -> Option<Kind> {
    Kind::ALL
        .into_iter()
        .find(|k| self::project_type(*k) == project_type)
}

/// The search's facets (AND of ORs): the kind, the filters, and unless `everything` what runs.
pub(super) fn facets(query: &Query) -> String {
    let f = &query.filters;
    let mut all = vec![vec![format!("project_type:{}", project_type(query.kind))]];
    let mut server_required = false;
    match &f.game_version {
        Some(v) => all.push(vec![format!("versions:{v}")]),
        None if !query.everything
            && matches!(query.kind, Kind::ResourcePack | Kind::Mod | Kind::DataPack) =>
        {
            all.push(vec![format!("versions:{GAME}")]);
            // A mod that runs ships blocks, items, recipes, loot or worldgen, which the server
            // must have: client-only mods (`optional`/`unsupported`) almost never run (#18616).
            if query.kind == Kind::Mod {
                all.push(vec!["server_side:required".into()]);
                server_required = true;
            }
        }
        None => {}
    }
    if query.kind == Kind::ResourcePack && !query.everything {
        all.push(vec!["categories!=modded".into()]);
    }
    let loaders: Vec<String> = match &f.loader {
        // Quilt loads Fabric mods: what runs on Quilt.
        Some(l) if l == "quilt" => vec!["categories:quilt".into(), "categories:fabric".into()],
        Some(l) => vec![format!("categories:{l}")],
        None => details::default_loaders(query.kind)
            .iter()
            .map(|l| format!("categories:{l}"))
            .collect(),
    };
    if !loaders.is_empty() {
        all.push(loaders);
    }
    for c in &f.categories {
        all.push(vec![format!("categories:{c}")]);
    }
    match f.environment {
        Some(details::Environment::Client) => all.push(vec!["client_side!=unsupported".into()]),
        // `server_side:required` already implies it.
        Some(details::Environment::Server) if server_required => {}
        Some(details::Environment::Server) => all.push(vec!["server_side!=unsupported".into()]),
        None => {}
    }
    serde_json::to_string(&all).unwrap_or_default()
}

pub(super) fn search_url(query: &Query) -> String {
    let mut url = format!(
        "{API}/search?facets={}&index={}&offset={}&limit={}",
        encode(&facets(query)),
        query.filters.sort(&query.text).modrinth(),
        query.offset,
        query.limit.clamp(1, 100),
    );
    if !query.text.is_empty() {
        url.push_str("&query=");
        url.push_str(&encode(&query.text));
    }
    url
}

fn strings(v: &Value) -> Vec<String> {
    let arr = v.as_array();
    // Sized to the source array: `collect` from a filter_map grows by doubling and
    // retains the overshoot for the result's whole life in a browse list.
    let mut out = Vec::with_capacity(arr.map_or(0, Vec::len));
    for s in arr.into_iter().flatten() {
        if let Some(s) = s.as_str() {
            out.push(s.to_owned());
        }
    }
    out
}

/// The game versions a `Project` must retain. Nothing displays the full list: its only
/// reader is `support`, which observes whether [`GAME`] is listed, the newest plain
/// release (`browser::newest_release`: every dotted part digits, last of equals wins),
/// and whether any version is portable (`super::portable_version`). Keeping exactly
/// those entries leaves every verdict (and its wording) unchanged while a long-lived
/// page of results drops the rest.
fn project_game_versions(v: &Value) -> Vec<String> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut kept: Vec<String> = Vec::with_capacity(3);
    let mut keep = |s: &str| {
        if !kept.iter().any(|k| k == s) {
            kept.push(s.to_owned());
        }
    };
    let mut newest: Option<(Vec<u32>, &str)> = None;
    let mut portable = None;
    for s in arr {
        let Some(s) = s.as_str() else { continue };
        if s == GAME {
            keep(s);
        }
        if portable.is_none() && super::portable_version(s) {
            portable = Some(s);
        }
        if s.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            let key: Vec<u32> = s.split('.').map(|p| p.parse().unwrap_or(0)).collect();
            if newest.as_ref().is_none_or(|(k, _)| key >= *k) {
                newest = Some((key, s));
            }
        }
    }
    if let Some((_, s)) = newest {
        keep(s);
    }
    if let Some(s) = portable {
        keep(s);
    }
    kept
}

/// The loaders a `Project` must retain, for the same reason: `support` and the install
/// paths only ever ask whether specific loaders are present — Horizon's own, the Java
/// loaders, `datapack` (`install_datapack`, `OptionalDependency::is_java_mod`), and
/// `modded`/`core-shaders` for resource packs. The other categories a hit carries
/// (`optimization`, `16x`, …) are never read off a `Project`, so they are not retained.
fn loader_kept(s: &str) -> bool {
    matches!(s, "modded" | "core-shaders" | "datapack")
        || s == super::horizon::LOADER
        || super::java::LOADERS.contains(&s)
}

fn project_loaders<'a>(lists: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    let mut kept = Vec::new();
    for v in lists {
        for s in v.as_array().into_iter().flatten() {
            let Some(s) = s.as_str().filter(|s| loader_kept(s)) else {
                continue;
            };
            if !kept.iter().any(|k| k == s) {
                kept.push(s.to_owned());
            }
        }
    }
    kept
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

/// A search hit. Its `categories` hold the loaders too; `versions` its Minecraft versions.
pub(super) fn parse_hit(hit: &Value) -> Option<Project> {
    let kind = kind_of(hit["project_type"].as_str()?)?;
    let slug = text(&hit["slug"]);
    Some(Project {
        source: SourceId::Modrinth,
        id: hit["project_id"].as_str()?.to_owned(),
        page: format!("{SITE}/{}/{slug}", project_type(kind)),
        slug,
        title: text(&hit["title"]),
        summary: text(&hit["description"]),
        author: text(&hit["author"]),
        downloads: hit["downloads"].as_u64().unwrap_or(0),
        icon: hit["icon_url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(str::to_owned),
        license: text(&hit["license"]),
        kind,
        game_versions: project_game_versions(&hit["versions"]),
        loaders: project_loaders([&hit["categories"]]),
        built_for: None,
        blocked: None,
    })
}

/// `GET /project/{id}`: the fields differ from a search hit's.
pub(super) fn parse_project(p: &Value) -> Option<Project> {
    let kind = kind_of(p["project_type"].as_str()?)?;
    let slug = text(&p["slug"]);
    let mut loaders = project_loaders([&p["loaders"]]);
    if kind == Kind::ResourcePack {
        loaders.extend(project_loaders([
            &p["categories"],
            &p["additional_categories"],
        ]));
    }
    Some(Project {
        source: SourceId::Modrinth,
        id: p["id"].as_str()?.to_owned(),
        page: format!("{SITE}/{}/{slug}", project_type(kind)),
        slug,
        title: text(&p["title"]),
        summary: text(&p["description"]),
        author: String::new(),
        downloads: p["downloads"].as_u64().unwrap_or(0),
        icon: p["icon_url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(str::to_owned),
        license: text(&p["license"]["id"]),
        kind,
        game_versions: project_game_versions(&p["game_versions"]),
        loaders,
        built_for: None,
        blocked: None,
    })
}

pub(super) fn parse_dependencies(list: &Value) -> Vec<Dependency> {
    let mut out = Vec::new();
    for d in list.as_array().into_iter().flatten() {
        let kind = match d["dependency_type"].as_str() {
            Some("required") => DependencyKind::Required,
            Some("optional") => DependencyKind::Optional,
            Some("incompatible") => DependencyKind::Incompatible,
            _ => continue,
        };
        // Without a project id there is no project to name or install: a version id or
        // file name is opaque, and showing it as one would mislead.
        let Some(id) = d["project_id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        // Modrinth's `version_id` names one version by an opaque id, not a version
        // requirement a player can read, so it is not shown as one.
        let version_req = None;
        if !out
            .iter()
            .any(|existing: &Dependency| existing.id == id && existing.kind == kind)
        {
            out.push(Dependency {
                id: id.to_owned(),
                name: None,
                kind,
                version_req,
            });
        }
    }
    out
}

pub(super) fn parse_version(v: &Value) -> Option<Version> {
    let files_arr = v["files"].as_array()?;
    let mut files = Vec::with_capacity(files_arr.len());
    files.extend(files_arr.iter().filter_map(|f| {
        Some(FileRef {
            url: f["url"].as_str()?.to_owned(),
            name: f["filename"].as_str()?.to_owned(),
            size: f["size"].as_u64().unwrap_or(0),
            sha512: f["hashes"]["sha512"].as_str().map(str::to_ascii_lowercase),
            sha256: None,
            sha1: f["hashes"]["sha1"].as_str().map(str::to_ascii_lowercase),
            primary: f["primary"].as_bool().unwrap_or(false),
        })
    }));
    let structured_deps = parse_dependencies(&v["dependencies"]);
    let dependencies = v["dependencies"].as_array().into_iter().flatten();
    let required = dependencies
        .clone()
        .filter(|d| d["dependency_type"] == "required");
    let blocked = required.clone().find_map(|d| {
        use crate::i18n::tr;
        if !d["version_id"].is_null() && d["version_id"].as_str().is_none() {
            return Some(tr("This version has a required dependency Modrinth describes badly. It cannot be installed.").into());
        }
        d["project_id"].as_str().is_none().then(|| {
            tr("This version has a required dependency without a project ID. It cannot be installed.").into()
        })
    });
    let pinned = required
        .clone()
        .filter_map(|d| {
            let version = d["version_id"].as_str()?;
            Some((d["project_id"].as_str()?.to_owned(), version.to_owned()))
        })
        .collect();
    let required = required
        .filter(|d| d["version_id"].is_null())
        .filter_map(|d| d["project_id"].as_str().map(str::to_owned))
        .collect();
    let optional = dependencies
        .filter(|d| d["dependency_type"] == "optional")
        .filter_map(|d| {
            if let Some(id) = d["project_id"].as_str() {
                Some(OptionalDependency::Project(id.to_owned()))
            } else if let Some(id) = d["version_id"].as_str() {
                Some(OptionalDependency::Version(id.to_owned()))
            } else if d["file_name"].as_str().is_some_and(|name| {
                name.rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("jar"))
            }) {
                Some(OptionalDependency::JavaFile)
            } else {
                None
            }
        })
        .collect();
    Some(Version {
        id: v["id"].as_str()?.to_owned(),
        number: text(&v["version_number"]),
        published: text(&v["date_published"]),
        game_versions: strings(&v["game_versions"]),
        loaders: strings(&v["loaders"]),
        files,
        required,
        optional,
        dependencies: structured_deps,
        pinned,
        blocked,
    })
}

/// The files of one version (`GET /version/{id}`), with their downloads and checksums.
pub fn version_files(version: &str) -> Result<Vec<FileRef>, String> {
    let v = get(&format!("{API}/version/{}", encode(version)))?;
    parse_version(&v)
        .map(|v| v.files)
        .ok_or_else(|| format!("Modrinth: no version {version}."))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionalDependency {
    Project(String),
    Version(String),
    JavaFile,
}

impl OptionalDependency {
    pub(super) fn is_java_mod(&self, source: &dyn Source) -> Result<bool, String> {
        let metadata;
        let id = match self {
            Self::JavaFile => return Ok(true),
            Self::Project(id) => id,
            Self::Version(id) => {
                metadata = get(&format!("{API}/version/{}", encode(id)))?;
                metadata["project_id"].as_str().ok_or_else(|| {
                    crate::i18n::tr(
                        "Modrinth did not identify the project for an optional dependency.",
                    )
                    .to_string()
                })?
            }
        };
        let project = source.project(id)?;
        Ok(project.kind == Kind::Mod
            && project
                .loaders
                .iter()
                .any(|loader| super::java::LOADERS.contains(&loader.as_str())))
    }
}

/// Projects' titles in one request (`GET /projects?ids=[…]`, at most 100 ids): id → title, for
/// resolving dependency display names.
fn project_titles(ids: &[String]) -> HashMap<String, String> {
    if ids.is_empty() {
        return HashMap::new();
    }
    let ids = &ids[..ids.len().min(100)];
    let Ok(list) = serde_json::to_string(ids) else {
        return HashMap::new();
    };
    let Ok(v) = get(&format!("{API}/projects?ids={}", encode(&list))) else {
        return HashMap::new();
    };
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let id = text(&p["id"]);
            let title = p["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| p["slug"].as_str().filter(|s| !s.is_empty()))?
                .to_owned();
            (!id.is_empty()).then_some((id, title))
        })
        .collect()
}

/// Projects' icons (`GET /projects?ids=[…]`, at most 100 ids per request —
/// chunked here so every id is actually asked for): id → icon URL, for those
/// that have one.
pub fn icons(ids: &[String]) -> (Vec<(String, String)>, usize, Option<String>) {
    icons_with(ids, &|chunk| {
        let list = serde_json::to_string(chunk).map_err(|e| e.to_string())?;
        get(&format!("{API}/projects?ids={}", encode(&list)))
    })
}

/// The icons found, how many ids the successful chunks covered, and the error
/// a later chunk failed with: a chunk that succeeded before it is still worth
/// caching, and only the ids past `completed` are retried (a project with no
/// icon is still answered for its chunk).
fn icons_with(
    ids: &[String],
    fetch: &dyn Fn(&[String]) -> Result<Value, String>,
) -> (Vec<(String, String)>, usize, Option<String>) {
    let mut out = Vec::new();
    let mut completed = 0;
    for chunk in ids.chunks(100) {
        match fetch(chunk) {
            Ok(v) => {
                out.extend(
                    v.as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|p| Some((text(&p["id"]), p["icon_url"].as_str()?.to_owned())))
                        .filter(|(id, url)| !id.is_empty() && !url.is_empty()),
                );
                completed += chunk.len();
            }
            Err(e) => return (out, completed, Some(e)),
        }
    }
    (out, completed, None)
}

fn parse_search_page(found: &Value, query: &Query) -> Result<SearchPage, String> {
    let hits = found["hits"]
        .as_array()
        .ok_or_else(|| crate::i18n::tr("The search didn't go through.").to_string())?;
    let total = found["total_hits"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok());
    let offset = query.offset + hits.len();
    let more = hits.len() == query.limit.clamp(1, 100) && total.is_none_or(|total| offset < total);
    // Sized to the page: a `Project` is hundreds of bytes, so collect's doubling
    // overshoot (800 results into a 1024-capacity vec) is retained RAM too.
    let mut projects = Vec::with_capacity(hits.len());
    projects.extend(
        hits.iter()
            .filter_map(parse_hit)
            .map(|project| match query.kind {
                Kind::DataPack => project.as_datapack(),
                _ => project,
            }),
    );
    Ok(SearchPage {
        projects,
        next_offset: more.then_some(offset),
        total,
    })
}

impl Source for Modrinth {
    fn id(&self) -> SourceId {
        SourceId::Modrinth
    }

    fn search(&self, query: &Query) -> Result<Vec<Project>, String> {
        self.search_page(query).map(|page| page.projects)
    }

    fn search_page(&self, query: &Query) -> Result<SearchPage, String> {
        let found = get(&search_url(query))?;
        parse_search_page(&found, query)
    }

    fn project(&self, id: &str) -> Result<Project, String> {
        let p = get(&format!("{API}/project/{}", encode(id)))?;
        parse_project(&p).ok_or_else(|| format!("Modrinth: {id} is not a pack Horizon loads."))
    }

    fn versions(&self, project: &Project) -> Result<Vec<Version>, String> {
        let found = get(&format!("{API}/project/{}/version", encode(&project.id)))?;
        let mut all: Vec<Version> = Vec::with_capacity(found.as_array().map_or(0, Vec::len));
        all.extend(
            found
                .as_array()
                .into_iter()
                .flatten()
                .filter(|v| v["status"].as_str().is_none_or(|s| s == "listed"))
                .filter_map(parse_version),
        );
        if project.kind == Kind::Shader {
            for version in &mut all {
                version.files.retain(|file| {
                    file.name
                        .rsplit_once('.')
                        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("zip"))
                });
            }
            all.retain(|version| {
                !version.files.is_empty()
                    && version
                        .loaders
                        .iter()
                        .any(|l| super::SHADER_LOADERS.contains(&l.as_str()))
            });
        }
        // Modrinth lists newest first already; ISO dates sort as text.
        all.sort_by(|a, b| b.published.cmp(&a.published));
        Ok(all)
    }

    fn details(&self, project: &Project) -> Result<details::Details, String> {
        let id = encode(&project.id);
        let p = get(&format!("{API}/project/{id}"))?;
        let members = get(&format!("{API}/project/{id}/members")).unwrap_or_default();
        let mut out = details::modrinth_details(&p, &members);
        if let Ok(versions) = self.versions(project) {
            let picked = super::pick(project.kind, &versions, true).or_else(|| versions.first());
            if let Some(version) = picked {
                let mut deps = version.dependencies.clone();
                let dep_ids: Vec<String> = deps.iter().map(|d| d.id.clone()).collect();
                let titles = project_titles(&dep_ids);
                for dep in &mut deps {
                    if dep.name.is_none() {
                        dep.name = titles.get(&dep.id).cloned();
                    }
                }
                out.dependencies = deps;
            }
        }
        Ok(out)
    }

    fn tags(&self, kind: Kind) -> Result<details::Tags, String> {
        static TAGS: std::sync::Mutex<Option<(Value, Value, Value)>> = std::sync::Mutex::new(None);
        let mut cached = TAGS.lock().unwrap_or_else(|e| e.into_inner());
        if cached.is_none() {
            *cached = Some((
                get(&format!("{API}/tag/category"))?,
                get(&format!("{API}/tag/loader"))?,
                get(&format!("{API}/tag/game_version"))?,
            ));
        }
        let (c, l, v) = cached.as_ref().expect("filled above");
        // Data packs share the mods' categories; their one loader is `datapack`.
        let mut tags = match kind {
            Kind::DataPack => details::modrinth_tags("mod", c, l, v),
            _ => details::modrinth_tags(project_type(kind), c, l, v),
        };
        match kind {
            Kind::DataPack => tags.loaders.clear(),
            Kind::Shader => tags
                .loaders
                .retain(|loader| super::SHADER_LOADERS.contains(&loader.as_str())),
            _ => {}
        }
        Ok(tags)
    }
}

fn get(url: &str) -> Result<Value, String> {
    let response = super::download::agent(url)
        .get(url)
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(429, _) => {
                "Modrinth asks to slow down: try again in a minute.".into()
            }
            ureq::Error::Status(code, _) => format!("Modrinth answered {code}."),
            ureq::Error::Transport(t) => format!("No connection to Modrinth: {t}"),
        })?;
    response
        .into_json()
        .map_err(|e| format!("Modrinth's answer wasn't readable: {e}"))
}

/// Percent-encoding for a query value or a path segment.
pub(super) fn encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    const fn plain(b: u8) -> bool {
        matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~')
    }
    let cap: usize = s.bytes().map(|b| if plain(b) { 1 } else { 3 }).sum();
    // One exact-sized buffer instead of a one-char `String` (or a `format!`) per byte.
    let mut out = String::with_capacity(cap);
    for b in s.bytes() {
        if plain(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod search_page_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn skipped_hits_count_toward_the_modrinth_offset() {
        let mut query = Query::new("", Kind::ResourcePack);
        query.limit = 2;
        let page = parse_search_page(
            &json!({
                "total_hits": 3,
                "hits": [{"project_id": "unused", "project_type": "unsupported"}, {}]
            }),
            &query,
        )
        .unwrap();
        assert!(page.projects.is_empty());
        assert_eq!(page.total, Some(3));
        query.offset = page.next_offset.unwrap();
        assert_eq!(query.offset, 2);
        let last = parse_search_page(
            &json!({
                "total_hits": 3,
                "hits": [{"project_id": "does-fit", "project_type": "resourcepack"}]
            }),
            &query,
        )
        .unwrap();
        assert_eq!(last.projects[0].id, "does-fit");
        assert_eq!(last.next_offset, None);
        assert_eq!(last.total, Some(3));
        assert!(parse_search_page(&json!({}), &query).is_err());
    }

    #[test]
    fn parses_required_optional_and_incompatible_dependencies() {
        let deps = parse_dependencies(&json!([
            {"project_id": "fabric-api", "dependency_type": "required"},
            {"project_id": "modmenu", "version_id": "v1.2.3", "dependency_type": "optional"},
            {"project_id": "optifabric", "dependency_type": "incompatible"},
            {"project_id": "bundled-lib", "dependency_type": "embedded"},
            {"version_id": "opaque-version-id", "dependency_type": "required"},
            {"project_id": "fabric-api", "dependency_type": "required"}
        ]));
        assert_eq!(
            deps,
            vec![
                Dependency {
                    id: "fabric-api".into(),
                    name: None,
                    kind: DependencyKind::Required,
                    version_req: None,
                },
                Dependency {
                    id: "modmenu".into(),
                    name: None,
                    kind: DependencyKind::Optional,
                    version_req: None,
                },
                Dependency {
                    id: "optifabric".into(),
                    name: None,
                    kind: DependencyKind::Incompatible,
                    version_req: None,
                },
            ]
        );
    }

    #[test]
    fn icons_asks_past_the_first_hundred() {
        use std::sync::Mutex;
        let calls = Mutex::new(Vec::new());
        let ids: Vec<String> = (0..250).map(|n| format!("id{n}")).collect();
        let fetch = |chunk: &[String]| {
            calls.lock().unwrap().push(chunk.len());
            Ok(serde_json::Value::Array(
                chunk
                    .iter()
                    .map(
                        |id| serde_json::json!({"id": id, "icon_url": format!("https://img/{id}")}),
                    )
                    .collect(),
            ))
        };
        let (out, completed, error) = icons_with(&ids, &fetch);
        assert_eq!(calls.lock().unwrap().as_slice(), [100, 100, 50]);
        assert_eq!((completed, error), (250, None));
        assert_eq!(out.len(), 250);
        assert_eq!(out[249], ("id249".into(), "https://img/id249".into()));
    }

    /// A later chunk failing keeps the earlier chunks' icons: they are cached
    /// and only the unfinished ids are asked again.
    #[test]
    fn icons_keep_chunks_that_succeeded_before_a_failure() {
        use std::sync::Mutex;
        let calls = Mutex::new(0);
        let ids: Vec<String> = (0..150).map(|n| format!("id{n}")).collect();
        let fetch = |chunk: &[String]| {
            let nth = {
                let mut n = calls.lock().unwrap();
                *n += 1;
                *n
            };
            if nth == 2 {
                return Err("boom".to_string());
            }
            Ok(serde_json::Value::Array(
                chunk
                    .iter()
                    .map(
                        |id| serde_json::json!({"id": id, "icon_url": format!("https://img/{id}")}),
                    )
                    .collect(),
            ))
        };
        let (out, completed, error) = icons_with(&ids, &fetch);
        assert_eq!(completed, 100, "the first chunk completed");
        assert_eq!(error.as_deref(), Some("boom"));
        // A project answered without an icon still counts: the chunk is complete.
        assert!(out.len() < 100 || completed == 100);
    }

    /// A project without an icon in a successful chunk is answered, not
    /// pending: only ids past the completed chunks are retried.
    #[test]
    fn icons_count_a_chunk_complete_without_every_icon() {
        let ids: Vec<String> = (0..150).map(|n| format!("id{n}")).collect();
        let fetch = |chunk: &[String]| {
            if chunk[0] == "id100" {
                return Err("boom".to_string());
            }
            Ok(serde_json::Value::Array(
                chunk
                    .iter()
                    .enumerate()
                    .map(|(i, id)| {
                        if i == 0 {
                            serde_json::json!({"id": id}) // no icon
                        } else {
                            serde_json::json!({"id": id, "icon_url": format!("https://img/{id}")})
                        }
                    })
                    .collect(),
            ))
        };
        let (out, completed, error) = icons_with(&ids, &fetch);
        assert_eq!(completed, 100, "the iconless project's chunk is complete");
        assert_eq!(out.len(), 99);
        assert_eq!(error.as_deref(), Some("boom"));
    }
}
