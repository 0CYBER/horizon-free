//! Published computed tables: `horizon-prepare pack-facts` writes the tables a preparation
//! computes into one archive, and `horizon-prepare assemble` combines them with the player's
//! own client jar and asset store, without Java (#1750).
//!
//! The archive holds `horizon-facts.json`, its index, then every table at its path from the
//! prepared resources root. The index names the Minecraft version, the output version that made
//! the tables, the preparation's manifest (assembly writes it back) and each table's SHA-256.
//! It holds no game file: [`classify`] sorts every file of a preparation into a table (packed),
//! a player file (assembly recreates it from the client jar or the asset index) or a run-time
//! file (neither), and an unknown file fails both commands, so a change to what preparation
//! writes has to say which it is here.

use crate::pyjson::{self, Value};
use crate::{Log, Progress};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The index member, first in the archive.
pub const INDEX: &str = "horizon-facts.json";

/// The index's layout: its fields, and how a table is named and hashed in it.
const FACTS_SCHEMA: i64 = 1;

/// The prepared resources' manifest.
const MANIFEST: &str = "horizon-resources.json";

/// One file of a preparation, by what a facts archive does with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Computed by the exporters, the data generator or the Rust tables: packed.
    Table,
    /// The player's own game files: assembly recreates it from the client jar or the asset
    /// index, so it never travels in the archive.
    Player,
    /// Run-time state (caches, stamps, locks, logs) or the manifest carried in the index:
    /// neither packed nor recreated.
    Ignored,
}

/// The computed tables at the preparation's root, and the two under `worldgen`. A finished
/// preparation has every one of them ([missing_required]).
const TABLES: [&str; 22] = [
    "attributes.json",
    "block-behaviours.json",
    "cached-collision.nbt",
    "command-registries.json",
    "commands.json",
    "creative-inventory.json",
    "damage-catalog.json",
    "datafix-tables.json",
    "entity-models.json",
    "entity-types.json",
    "facts.json",
    "gameplay-facts.json",
    "items.json",
    "landing-definitions.json",
    "mob-data.json",
    "model-states.json",
    "movement-properties.nbt",
    "occlusion.nbt",
    "player-float-ids.json",
    "registries.json",
    "render-definitions.json",
    "worldgen/block_flags.json",
];

/// Table folders: every file under them is computed.
const TABLE_DIRS: [&str; 3] = [
    "biome-parameters/",
    "worldgen/biome_parameters/",
    "worldgen/blocks/",
];

/// The tables under `worldgen` that are single files, not a folder.
const WORLDGEN_TABLES: [&str; 1] = ["worldgen/presets.json"];

/// What a facts archive does with `relative` (a `/` path from the prepared resources root),
/// or None for a file it does not know: a new preparation output must be classified here.
fn classify(relative: &str) -> Option<Kind> {
    // Run-time state, and what other programs leave in a folder.
    let name = relative.rsplit('/').next().unwrap_or(relative);
    if matches!(
        relative,
        MANIFEST | "horizon-prepare.json" | ".horizon-prepare.lock" | "horizon-sprites.cache"
    ) || relative == "horizon-data.bin"
        || relative.starts_with("horizon-data.bin.")
        || relative.ends_with(".log")
        || relative.ends_with(".tmp")
        || matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
        || name.starts_with("._")
        // The exporters' compiled classes, kept beside their output by older preparations.
        || relative.starts_with("classes/")
        || relative.starts_with("client-classes/")
    {
        return Some(Kind::Ignored);
    }
    if TABLES.contains(&relative)
        || WORLDGEN_TABLES.contains(&relative)
        || TABLE_DIRS.iter().any(|dir| relative.starts_with(dir))
    {
        return Some(Kind::Table);
    }
    if relative.starts_with("assets/") || relative.starts_with("data/") {
        return Some(Kind::Player);
    }
    if matches!(
        relative,
        "pack.png"
            | "asset-index.json"
            | "block-tags.json"
            | "damage-tags.json"
            | "damage-types.json"
    ) || relative.starts_with("worldgen/structure/")
    {
        return Some(Kind::Player);
    }
    // The world generator's registry bundles, re-serialized from the jars' data pack.
    if let Some(bundle) = relative
        .strip_prefix("worldgen/")
        .and_then(|rest| rest.strip_suffix(".json"))
    {
        if crate::WORLDGEN_BUNDLES
            .iter()
            .any(|(name, _)| *name == bundle)
        {
            return Some(Kind::Player);
        }
    }
    None
}

/// The first table a finished preparation has that `tables` lacks, or None. The world
/// generator's preset layouts are either `worldgen/presets.json` or files under
/// `worldgen/biome_parameters/`, so either satisfies them.
fn missing_required<'a>(tables: impl Iterator<Item = &'a str>) -> Option<&'static str> {
    let tables: Vec<&str> = tables.collect();
    if let Some(missing) = TABLES.iter().find(|name| !tables.contains(name)) {
        return Some(missing);
    }
    if !tables.contains(&"worldgen/presets.json")
        && !tables
            .iter()
            .any(|name| name.starts_with("worldgen/biome_parameters/"))
    {
        return Some("worldgen/presets.json");
    }
    None
}

/// A table's name from an archive: a plain relative `/` path that cannot climb out of the
/// folder it is written into, on any platform (`\` is a separator on Windows).
fn safe_table(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('\\')
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Every regular file under `dir`, as `/` paths from `prefix`, sorted; symlinks are left out
/// (a table is a file inside the preparation, never a link to somewhere else).
fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| format!("{} is not UTF-8", entry.path().display()))?
            .to_string();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_dir() {
            walk(&path, &relative, out)?;
        } else if meta.is_file() {
            out.push(relative);
        }
    }
    Ok(())
}

/// Packs the computed tables of the preparation at `resources` into `out`
/// (`horizon-facts-<version>.zip`), and returns it. It refuses a folder that is not a finished
/// preparation of this preparer, and a file it cannot classify.
pub fn pack_facts(resources: &Path, out: &Path, log: Log) -> Result<PathBuf, String> {
    // The same lock preparation holds while it replaces tables: a table is hashed and packed
    // as one version of it. hold_lock creates its folder, so a missing one is refused first.
    if !resources.is_dir() {
        return Err(format!("{} is not a preparation", resources.display()));
    }
    let _lock = crate::hold_lock(resources, log)?;
    let manifest_path = resources.join(MANIFEST);
    let manifest = crate::read_json(&manifest_path)
        .map_err(|e| format!("{} is not a preparation: {e}", resources.display()))?;
    if manifest.get("schema").and_then(Value::as_i64) != Some(crate::SCHEMA) {
        return Err(format!(
            "{} was prepared with another layout (schema {:?}), this preparer writes {}: prepare again",
            resources.display(),
            manifest.get("schema").and_then(Value::as_i64),
            crate::SCHEMA
        ));
    }
    let minecraft = manifest
        .get("minecraft")
        .and_then(Value::as_str)
        .ok_or("horizon-resources.json names no Minecraft version")?
        .to_string();
    let stamp_path = resources.join(crate::check::STAMP);
    let stamp = crate::read_json(&stamp_path).map_err(|_| {
        format!(
            "{} is not a finished preparation (no {}): run horizon-prepare --prepare",
            resources.display(),
            stamp_path.display()
        )
    })?;
    let output_version = stamp
        .get("output_version")
        .and_then(Value::as_i64)
        .ok_or("horizon-prepare.json names no output version")?;
    if output_version != i64::from(crate::OUTPUT_VERSION) {
        return Err(format!(
            "the preparation is output version {output_version}, this preparer makes {}: prepare again",
            crate::OUTPUT_VERSION
        ));
    }

    let mut files = Vec::new();
    walk(resources, "", &mut files)?;
    files.sort();
    let mut tables = Vec::new();
    for relative in files {
        match classify(&relative) {
            Some(Kind::Table) => tables.push(relative),
            Some(Kind::Player | Kind::Ignored) => {}
            None => {
                return Err(format!(
                    "{relative} is neither a computed table nor a player file: classify it in \
                     crates/horizon-prepare/src/facts.rs"
                ));
            }
        }
    }
    if let Some(missing) = missing_required(tables.iter().map(String::as_str)) {
        return Err(format!(
            "{} has no {missing}: it is not a complete preparation",
            resources.display()
        ));
    }

    // Every table's hash first, so the index written ahead of them is theirs.
    let mut hashes = Vec::with_capacity(tables.len());
    for relative in &tables {
        let path = resources.join(relative);
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        hashes.push((relative.clone(), Value::Str(crate::sha256_hex(&data))));
    }
    let index = Value::Object(vec![
        ("schema".into(), Value::Int(FACTS_SCHEMA.to_string())),
        ("minecraft".into(), Value::Str(minecraft)),
        (
            "output_version".into(),
            Value::Int(output_version.to_string()),
        ),
        (
            "sources_sha256".into(),
            Value::Str(crate::SOURCES_SHA256.to_string()),
        ),
        ("manifest".into(), manifest),
        ("files".into(), Value::Object(hashes)),
    ]);

    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::mkdir(parent)?;
    }
    let file = fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut archive = zip::ZipWriter::new(file);
    // The same bytes on every machine: a fixed date, sorted members, one compression.
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    let mut member = |name: &str, data: &[u8]| -> Result<(), String> {
        archive
            .start_file(name, options)
            .map_err(|e| format!("{name}: {e}"))?;
        archive.write_all(data).map_err(|e| format!("{name}: {e}"))
    };
    let text = pyjson::dumps(&index, &pyjson::INDENT2) + "\n";
    member(INDEX, text.as_bytes())?;
    for relative in &tables {
        let path = resources.join(relative);
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        member(relative, &data)?;
    }
    archive.finish().map_err(|e| e.to_string())?;
    log(&format!(
        "Packed {} computed tables into {}",
        tables.len(),
        out.display()
    ));
    Ok(out.to_path_buf())
}

/// The most a facts archive's index may unpack to.
const MAX_INDEX: u64 = 16 << 20;
/// The most a facts archive's tables may unpack to together.
const MAX_TABLES: u64 = 1 << 30;

/// A facts archive's index, read and checked against the files it names.
struct Facts {
    manifest: Value,
    minecraft: String,
    files: Vec<(String, String)>,
}

/// Reads and checks `path`'s index: this preparer's facts schema, resources layout and output
/// version, every named file a computed table, and no member the index does not name.
fn read_facts(path: &Path) -> Result<Facts, String> {
    let mut archive = crate::open_zip(path)?;
    let text = crate::zip_bytes_within(&mut archive, INDEX, MAX_INDEX)?;
    let text = String::from_utf8(text).map_err(|e| format!("{INDEX}: {e}"))?;
    let index = pyjson::loads(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if index.get("schema").and_then(Value::as_i64) != Some(FACTS_SCHEMA) {
        return Err(format!(
            "{} is not a facts archive this preparer reads (schema {:?})",
            path.display(),
            index.get("schema").and_then(Value::as_i64)
        ));
    }
    let manifest = index
        .get("manifest")
        .cloned()
        .ok_or("horizon-facts.json has no manifest")?;
    if manifest.get("schema").and_then(Value::as_i64) != Some(crate::SCHEMA) {
        return Err(format!(
            "the facts were prepared with another layout (schema {:?}), this preparer reads {}",
            manifest.get("schema").and_then(Value::as_i64),
            crate::SCHEMA
        ));
    }
    let minecraft = index
        .get("minecraft")
        .and_then(Value::as_str)
        .ok_or("horizon-facts.json names no Minecraft version")?
        .to_string();
    if manifest.get("minecraft").and_then(Value::as_str) != Some(minecraft.as_str()) {
        return Err("horizon-facts.json and its manifest name different versions".into());
    }
    let output_version = index
        .get("output_version")
        .and_then(Value::as_i64)
        .ok_or("horizon-facts.json names no output version")?;
    if output_version != i64::from(crate::OUTPUT_VERSION) {
        return Err(format!(
            "the facts are output version {output_version}, this preparer makes {}: use the \
             release's facts or prepare again",
            crate::OUTPUT_VERSION
        ));
    }
    let files: Vec<(String, String)> = index
        .get("files")
        .and_then(Value::as_object)
        .ok_or("horizon-facts.json names no files")?
        .iter()
        .map(|(name, hash)| {
            if classify(name) != Some(Kind::Table) {
                return Err(format!(
                    "{name} in the facts archive is not a computed table"
                ));
            }
            if !safe_table(name) {
                return Err(format!(
                    "{name} in the facts archive is not a safe relative path"
                ));
            }
            let hash = hash
                .as_str()
                .ok_or_else(|| format!("{name} has no hash in the facts index"))?;
            Ok((name.clone(), hash.to_string()))
        })
        .collect::<Result<_, String>>()?;
    let mut sorted = files.clone();
    sorted.sort();
    if files != sorted {
        return Err("the facts index names its files out of order or twice".into());
    }
    if let Some(missing) = missing_required(files.iter().map(|(name, _)| name.as_str())) {
        return Err(format!(
            "the facts archive has no {missing}: it is not a complete preparation"
        ));
    }
    let mut members = crate::zip_names(&archive)?;
    members.sort();
    let mut expected: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    expected.push(INDEX.to_string());
    expected.sort();
    if members != expected {
        return Err(format!(
            "{} holds members its index does not name: {}",
            path.display(),
            unnamed(&members, &expected)
        ));
    }
    Ok(Facts {
        manifest,
        minecraft,
        files,
    })
}

/// The first few of `members` that aren't in `expected`, which is sorted, and how many more there are.
fn unnamed(members: &[String], expected: &[String]) -> String {
    const SHOWN: usize = 10;
    let mut rest = members
        .iter()
        .filter(|member| expected.binary_search(member).is_err());
    let shown: Vec<&str> = rest.by_ref().take(SHOWN).map(String::as_str).collect();
    let mut text = shown.join(", ");
    let more = rest.count();
    if more > 0 {
        text += &format!(" and {more} more");
    }
    text
}

/// Every table in `facts` is the one its index hashed, and together they are at most `limit` bytes.
fn verify(archive: &mut crate::Jar, facts: &Facts, limit: u64) -> Result<(), String> {
    let mut total = 0;
    for (name, hash) in &facts.files {
        let data = crate::zip_bytes(archive, name)?;
        total += data.len() as u64;
        if total > limit {
            return Err(format!(
                "the facts archive's tables are over {} MiB unpacked",
                limit >> 20
            ));
        }
        if crate::sha256_hex(&data) != *hash {
            return Err(format!("{name} is not the table the facts index names"));
        }
    }
    Ok(())
}

/// What assembly reads: the published tables, and the player's own files.
pub struct Sources<'a> {
    /// The facts archive (`horizon-facts-<version>.zip`).
    pub facts: &'a Path,
    /// The player's client jar, the pinned one.
    pub client_jar: &'a Path,
    /// The version's asset index (`assets/indexes/<id>.json`).
    pub asset_index: &'a Path,
    /// The asset store (`assets/objects` beside `indexes`); None to take it from the index's
    /// place in the store.
    pub assets_dir: Option<&'a Path>,
}

/// Assembles the prepared resources at `out` from `sources`, without Java: the client jar's
/// assets and data, the asset index's extras, the world generator's bundle from the jar, and
/// the published computed tables over them. Returns `out`.
pub fn assemble(
    sources: &Sources,
    out: &Path,
    log: Log,
    progress: Progress,
) -> Result<PathBuf, String> {
    progress(0.0);
    let facts = read_facts(sources.facts)?;
    let mut archive = crate::open_zip(sources.facts)?;
    // Nothing is written from a damaged or foreign archive.
    verify(&mut archive, &facts, MAX_TABLES)?;
    let client_sha256 = crate::digest(sources.client_jar, "sha256")?;
    if let Some(pinned) = facts.manifest.get("client_sha256").and_then(Value::as_str) {
        if pinned != client_sha256 {
            return Err(format!(
                "{} is not the pinned client jar (sha256 {client_sha256}, these tables are for {pinned})",
                sources.client_jar.display()
            ));
        }
    }
    let index = fs::read(sources.asset_index)
        .map_err(|e| format!("{}: {e}", sources.asset_index.display()))?;
    let store = match sources.assets_dir {
        Some(dir) => dir.to_path_buf(),
        None => sources
            .asset_index
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| {
                format!(
                    "--assets-dir is needed: {} is not in <assets>/indexes/",
                    sources.asset_index.display()
                )
            })?
            .to_path_buf(),
    };

    crate::mkdir(out)?;
    let _lock = crate::hold_lock(out, log)?;
    // Not current once this replaces anything: --check must not accept a half-replaced output.
    crate::check::remove_stamp(out)?;
    let mut assets = crate::sounds::assets_from_index(&store, out, &index)?;
    log("Copying the client's assets and data");
    crate::extract_client_resources(sources.client_jar, out, Some(&mut assets))?;
    // The jar's exported registry text, as preparation writes it: assembly has the client jar,
    // which holds both sides' data pack.
    let mut client = crate::open_zip(sources.client_jar)?;
    for (name, folder) in [
        ("block-tags.json", "data/minecraft/tags/block/"),
        ("damage-tags.json", "data/minecraft/tags/damage_type/"),
        ("damage-types.json", "data/minecraft/damage_type/"),
    ] {
        crate::write_json(
            &out.join(name),
            &crate::json_resources(&mut client, folder)?,
        )?;
    }
    drop(client);
    crate::write_worldgen_bundles(
        sources.client_jar,
        sources.client_jar,
        &out.join("worldgen"),
        log,
    )?;
    crate::sounds::optional_imports(Ok(&mut assets), log);
    crate::write_if_changed(&out.join("asset-index.json"), &index)?;
    progress(0.5);

    // The tables last: a table replaces a same-named file from the jar.
    for (name, _) in &facts.files {
        let path = out.join(name);
        let data = crate::zip_bytes(&mut archive, name)?;
        if let Some(parent) = path.parent() {
            crate::mkdir(parent)?;
        }
        crate::write(&path, &data)?;
    }
    crate::write_json(&out.join(MANIFEST), &facts.manifest)?;
    crate::check::write_stamp(out)?;
    progress(1.0);
    log(&format!(
        "Assembled Minecraft {} resources from {} into {}",
        facts.minecraft,
        sources.facts.display(),
        out.display()
    ));
    Ok(out.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::Digest;
    use std::io::Write;

    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-facts-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn manifest(client_sha256: &str) -> String {
        format!(
            r#"{{"schema": {}, "minecraft": "9.9", "client_sha256": "{client_sha256}", "server_sha256": "s", "data_version": 1}}"#,
            crate::SCHEMA
        )
    }

    /// A finished preparation with one file of each kind.
    fn preparation(tag: &str, client_sha256: &str) -> PathBuf {
        let root = folder(tag);
        write(&root.join(MANIFEST), manifest(client_sha256).as_bytes());
        write(
            &root.join("horizon-prepare.json"),
            format!("{{\"output_version\": {}}}", crate::OUTPUT_VERSION).as_bytes(),
        );
        // Every table a finished preparation has, and one of the preset layouts.
        for table in TABLES {
            write(&root.join(table), b"{}");
        }
        write(&root.join("facts.json"), b"{\"states\": []}");
        write(&root.join("worldgen/blocks/cached-support.nbt"), b"support");
        write(&root.join("biome-parameters/overworld.json"), b"{}");
        write(
            &root.join("worldgen/biome_parameters/overworld.json"),
            b"{}",
        );
        // The player's own files: never in the archive.
        write(
            &root.join("assets/minecraft/textures/block/stone.png"),
            b"\x89PNG",
        );
        write(&root.join("damage-tags.json"), b"{}");
        write(&root.join("damage-types.json"), b"{}");
        write(&root.join("data/minecraft/recipe/stick.json"), b"{}");
        write(&root.join("pack.png"), b"icon");
        write(&root.join("asset-index.json"), b"{}");
        write(&root.join("block-tags.json"), b"{}");
        write(
            &root.join("worldgen/biomes.json"),
            b"{\"minecraft:plains\": {}}",
        );
        write(
            &root.join("worldgen/structure/minecraft/fossil/spine_1.nbt"),
            b"\x1f\x8b",
        );
        // Run-time files: neither.
        write(&root.join("horizon-data.bin"), b"data");
        write(&root.join("horizon-sprites.cache"), b"cache");
        write(&root.join(".horizon-prepare.lock"), b"");
        write(&root.join("model-state-export.log"), b"log");
        root
    }

    fn empty_log(_: &str) {}
    fn empty_progress(_: f32) {}

    #[test]
    fn pack_facts_keeps_the_computed_tables_only() {
        let root = preparation("tables", "c");
        let out =
            std::env::temp_dir().join(format!("horizon-facts-tables-{}.zip", std::process::id()));
        pack_facts(&root, &out, &empty_log).unwrap();
        let mut archive = crate::open_zip(&out).unwrap();
        let index = pyjson::loads(&crate::zip_text(&mut archive, INDEX).unwrap()).unwrap();
        let files: Vec<&str> = index
            .get("files")
            .and_then(Value::as_object)
            .unwrap()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let mut expected: Vec<&str> = TABLES.to_vec();
        expected.extend([
            "biome-parameters/overworld.json",
            "worldgen/biome_parameters/overworld.json",
            "worldgen/blocks/cached-support.nbt",
        ]);
        expected.sort();
        assert_eq!(files, expected);
        // The jar's registry text is the player's, recreated by assembly, never packed.
        for player in ["block-tags.json", "damage-tags.json", "damage-types.json"] {
            assert!(!files.contains(&player), "{player} was packed");
        }
        assert_eq!(index.get("minecraft").and_then(Value::as_str), Some("9.9"));
        assert_eq!(
            index
                .get("manifest")
                .and_then(|m| m.get("client_sha256"))
                .and_then(Value::as_str),
            Some("c")
        );
        let mut members = crate::zip_names(&archive).unwrap();
        members.sort();
        let mut expected: Vec<String> = files.iter().map(|name| name.to_string()).collect();
        expected.push(INDEX.into());
        expected.sort();
        assert_eq!(members, expected);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_file(&out).unwrap();
    }

    #[test]
    fn pack_facts_is_the_same_archive_every_time() {
        let root = preparation("same", "c");
        let dir = folder("same-out");
        let (first, second) = (dir.join("a.zip"), dir.join("b.zip"));
        pack_facts(&root, &first, &empty_log).unwrap();
        pack_facts(&root, &second, &empty_log).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pack_facts_refuses_an_unclassified_file() {
        let root = preparation("mystery", "c");
        write(&root.join("mystery.bin"), b"?");
        let out =
            std::env::temp_dir().join(format!("horizon-facts-mystery-{}.zip", std::process::id()));
        let error = pack_facts(&root, &out, &empty_log).unwrap_err();
        assert!(error.contains("mystery.bin"), "{error}");
        assert!(!out.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pack_facts_refuses_an_unfinished_or_foreign_preparation() {
        let unfinished = preparation("unfinished", "c");
        fs::remove_file(unfinished.join("horizon-prepare.json")).unwrap();
        let out = std::env::temp_dir().join(format!(
            "horizon-facts-unfinished-{}.zip",
            std::process::id()
        ));
        assert!(pack_facts(&unfinished, &out, &empty_log)
            .unwrap_err()
            .contains("not a finished preparation"));
        let foreign = preparation("foreign", "c");
        write(
            &foreign.join("horizon-prepare.json"),
            b"{\"output_version\": 0}",
        );
        assert!(pack_facts(&foreign, &out, &empty_log)
            .unwrap_err()
            .contains("prepare again"));
        fs::remove_dir_all(&unfinished).unwrap();
        fs::remove_dir_all(&foreign).unwrap();
    }

    #[test]
    fn pack_facts_refuses_a_missing_folder_without_creating_it() {
        let dir = folder("missing");
        let missing = dir.join("resources");
        let out = dir.join("facts.zip");
        let error = pack_facts(&missing, &out, &empty_log).unwrap_err();
        assert!(error.contains("not a preparation"), "{error}");
        assert!(!missing.exists());
        assert!(!out.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pack_facts_refuses_an_incomplete_preparation() {
        let root = preparation("incomplete", "c");
        fs::remove_file(root.join("items.json")).unwrap();
        let out = std::env::temp_dir().join(format!(
            "horizon-facts-incomplete-{}.zip",
            std::process::id()
        ));
        let error = pack_facts(&root, &out, &empty_log).unwrap_err();
        assert!(error.contains("items.json"), "{error}");
        assert!(!out.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pack_facts_takes_either_preset_layout() {
        let root = preparation("presets", "c");
        fs::remove_file(root.join("worldgen/biome_parameters/overworld.json")).unwrap();
        write(&root.join("worldgen/presets.json"), b"{}");
        let out =
            std::env::temp_dir().join(format!("horizon-facts-presets-{}.zip", std::process::id()));
        pack_facts(&root, &out, &empty_log).unwrap();
        fs::remove_dir_all(&root).unwrap();
        fs::remove_file(&out).unwrap();
    }

    /// A client jar with a version, block tags, sounds and both sides' worldgen data.
    fn client_jar(path: &Path) -> String {
        let mut archive = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        let mut members: Vec<(String, Vec<u8>)> = vec![
            ("version.json".into(), b"{\"world_version\": 1}".to_vec()),
            (
                "assets/minecraft/textures/block/stone.png".into(),
                b"jar stone".to_vec(),
            ),
            (
                "assets/minecraft/sounds.json".into(),
                b"{\"a\": {}}".to_vec(),
            ),
            (
                "data/minecraft/tags/block/mineable/pickaxe.json".into(),
                b"[\"minecraft:stone\"]".to_vec(),
            ),
            (
                "data/minecraft/damage_type/fall.json".into(),
                b"{\"message_id\": \"fall\"}".to_vec(),
            ),
            (
                "data/minecraft/tags/damage_type/bypasses_armor.json".into(),
                b"{\"values\": [\"minecraft:fall\"]}".to_vec(),
            ),
            (
                "data/minecraft/structure/fossil/spine_1.nbt".into(),
                b"structure".to_vec(),
            ),
            ("pack.png".into(), b"icon".to_vec()),
        ];
        for (name, folder) in crate::WORLDGEN_BUNDLES {
            members.push((
                format!("data/minecraft/{folder}/test.json"),
                format!("{{\"horizon:{name}\": {{}}}}").into_bytes(),
            ));
        }
        for (name, data) in &members {
            archive.start_file(name.as_str(), options).unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap();
        crate::sha256_hex(&fs::read(path).unwrap())
    }

    /// A PNG's signature and IHDR size, all the panorama check reads.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(width.to_be_bytes());
        png.extend(height.to_be_bytes());
        png
    }

    /// An asset store holding every extra a complete preparation has, and its index file.
    fn asset_index(dir: &Path) -> PathBuf {
        let store = dir.join("assets");
        let mut objects: Vec<(&str, Vec<u8>)> = vec![
            ("pack.mcmeta", b"{\"language\": {\"fr_fr\": {}}}".to_vec()),
            ("minecraft/lang/fr_fr.json", b"{}".to_vec()),
            ("minecraft/font/include/unifont.json", b"{}".to_vec()),
            ("minecraft/font/unifont.zip", b"PK unifont".to_vec()),
            (
                "minecraft/resourcepacks/programmer_art.zip",
                b"PK art".to_vec(),
            ),
            (
                "minecraft/resourcepacks/high_contrast.zip",
                b"PK contrast".to_vec(),
            ),
        ];
        for face in 0..6 {
            let name = format!("minecraft/textures/gui/title/background/panorama_{face}.png");
            objects.push((Box::leak(name.into_boxed_str()), png_header(2, 2)));
        }
        objects.push((
            "minecraft/textures/gui/title/background/panorama_overlay.png",
            b"overlay".to_vec(),
        ));
        let mut entries = String::new();
        for (i, (name, data)) in objects.iter().enumerate() {
            let hash = crate::hex(&sha1::Sha1::digest(data));
            write(&store.join("objects").join(&hash[..2]).join(&hash), data);
            if i > 0 {
                entries.push(',');
            }
            entries.push_str(&format!(
                "\"{name}\": {{\"hash\": \"{hash}\", \"size\": {}}}",
                data.len()
            ));
        }
        let index = store.join("indexes").join("7.json");
        write(&index, format!("{{\"objects\": {{{entries}}}}}").as_bytes());
        index
    }

    #[test]
    fn preparing_again_restores_a_texture_missing_from_the_data_file() {
        let dir = folder("repair");
        let client = dir.join("client.jar");
        let client_sha = client_jar(&client);
        let resources = preparation("repair-prep", &client_sha);
        let index = asset_index(&dir);
        let facts = dir.join("facts.zip");
        pack_facts(&resources, &facts, &empty_log).unwrap();
        let out = dir.join("out");
        let sources = Sources {
            facts: &facts,
            client_jar: &client,
            asset_index: &index,
            assets_dir: None,
        };
        assemble(&sources, &out, &empty_log, &empty_progress).unwrap();
        use horizon_core::prepared_files;
        let manifest = fs::read(out.join(MANIFEST)).unwrap();
        let texture = out.join("assets/minecraft/textures/block/stone.png");
        fs::remove_file(&texture).unwrap();
        prepared_files::write(&out).unwrap();
        assert!(prepared_files::usable(&out));
        let cache = out.join(prepared_files::FILE_NAME);
        let shared = dir.join("shared.bin");
        fs::hard_link(&cache, &shared).unwrap();
        let original = fs::read(&shared).unwrap();
        let held = fs::File::open(&cache).unwrap();

        assemble(&sources, &out, &empty_log, &empty_progress).unwrap();
        assert_eq!(fs::read(out.join(MANIFEST)).unwrap(), manifest);
        assert_eq!(fs::read(&texture).unwrap(), b"jar stone");
        assert_eq!(prepared_files::read(&texture).unwrap(), b"jar stone");
        assert_eq!(fs::read(shared).unwrap(), original);
        drop(held);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn assemble_rebuilds_a_preparation_without_java() {
        let dir = folder("assemble");
        let client = dir.join("client.jar");
        let client_sha = client_jar(&client);
        let resources = preparation("assemble-prep", &client_sha);
        let index = asset_index(&dir);
        let facts = dir.join("facts.zip");
        pack_facts(&resources, &facts, &empty_log).unwrap();
        let out = dir.join("out");
        let sources = Sources {
            facts: &facts,
            client_jar: &client,
            asset_index: &index,
            assets_dir: None,
        };
        assemble(&sources, &out, &empty_log, &empty_progress).unwrap();
        // The tables, and the player's own files under them.
        assert_eq!(
            fs::read(out.join("facts.json")).unwrap(),
            b"{\"states\": []}"
        );
        assert!(out
            .join("assets/minecraft/textures/block/stone.png")
            .is_file());
        assert!(out
            .join("data/minecraft/tags/block/mineable/pickaxe.json")
            .is_file());
        assert!(pyjson::loads(&fs::read_to_string(out.join("block-tags.json")).unwrap()).is_ok());
        // The registry text preparation exports is recreated from the jar, not taken from the
        // tables: the preparation's copies are not in the archive.
        let damage_tags =
            pyjson::loads(&fs::read_to_string(out.join("damage-tags.json")).unwrap()).unwrap();
        assert_eq!(
            damage_tags
                .get("minecraft:bypasses_armor")
                .and_then(Value::as_str),
            Some("{\"values\": [\"minecraft:fall\"]}")
        );
        let damage_types =
            pyjson::loads(&fs::read_to_string(out.join("damage-types.json")).unwrap()).unwrap();
        assert!(damage_types.get("minecraft:fall").is_some());
        // The world generator's bundle and its structure template, from the jar.
        assert!(out.join("worldgen/biomes.json").is_file());
        assert!(out
            .join("worldgen/structure/minecraft/fossil/spine_1.nbt")
            .is_file());
        // The asset index's extras.
        assert!(out.join("assets/minecraft/lang/fr_fr.json").is_file());
        assert!(out.join("assets/pack.mcmeta").is_file());
        assert!(out.join("asset-index.json").is_file());
        // What --check reads: the manifest, the stamp, and nothing missing.
        let version = dir.join("version");
        write(
            &version.join("research-lock.json"),
            br#"{"minecraft": {"version": "9.9", "java_major": 25}}"#,
        );
        assert_eq!(
            crate::check::check(&version, &out).unwrap(),
            Vec::<String>::new()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn assemble_drops_the_old_stamp_before_replacing_the_output() {
        let dir = folder("stale-stamp");
        let client = dir.join("client.jar");
        let client_sha = client_jar(&client);
        let resources = preparation("stale-stamp-prep", &client_sha);
        let index = asset_index(&dir);
        let facts = dir.join("facts.zip");
        pack_facts(&resources, &facts, &empty_log).unwrap();
        let out = dir.join("out");
        write(
            &out.join(crate::check::STAMP),
            format!("{{\"output_version\": {}}}", crate::OUTPUT_VERSION).as_bytes(),
        );
        // A file where assembly makes the world generator's folder: it fails after replacing
        // the assets and data.
        write(&out.join("worldgen"), b"not a folder");
        let sources = Sources {
            facts: &facts,
            client_jar: &client,
            asset_index: &index,
            assets_dir: None,
        };
        assert!(assemble(&sources, &out, &empty_log, &empty_progress).is_err());
        assert!(!out.join(crate::check::STAMP).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn assemble_refuses_a_foreign_client_jar() {
        let dir = folder("foreign-jar");
        let client = dir.join("client.jar");
        client_jar(&client);
        let resources = preparation("foreign-jar-prep", "not that jar");
        let index = asset_index(&dir);
        let facts = dir.join("facts.zip");
        pack_facts(&resources, &facts, &empty_log).unwrap();
        let out = dir.join("out");
        let sources = Sources {
            facts: &facts,
            client_jar: &client,
            asset_index: &index,
            assets_dir: None,
        };
        let error = assemble(&sources, &out, &empty_log, &empty_progress).unwrap_err();
        assert!(error.contains("not the pinned client jar"), "{error}");
        assert!(!out.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A hand-made archive, its index naming `files`: none of pack_facts would write it, so
    /// reading must refuse it.
    fn archive(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let out = dir.join("handmade.zip");
        let hashes = files
            .iter()
            .map(|(name, data)| (name.to_string(), Value::Str(crate::sha256_hex(data))))
            .collect();
        let index = Value::Object(vec![
            ("schema".into(), Value::Int(FACTS_SCHEMA.to_string())),
            ("minecraft".into(), Value::str("9.9")),
            (
                "output_version".into(),
                Value::Int(crate::OUTPUT_VERSION.to_string()),
            ),
            ("manifest".into(), pyjson::loads(&manifest("c")).unwrap()),
            ("files".into(), Value::Object(hashes)),
        ]);
        let mut zip = zip::ZipWriter::new(fs::File::create(&out).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(INDEX, options).unwrap();
        zip.write_all((pyjson::dumps(&index, &pyjson::INDENT2) + "\n").as_bytes())
            .unwrap();
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        out
    }

    #[test]
    fn assemble_refuses_tables_that_name_game_files() {
        let dir = folder("smuggle");
        let facts = archive(&dir, &[("assets/minecraft/x.png", b"mojang")]);
        let error = match read_facts(&facts) {
            Err(error) => error,
            Ok(_) => panic!("an index naming a game file was read"),
        };
        assert!(error.contains("not a computed table"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn assemble_refuses_escaping_table_names() {
        let dir = folder("escape");
        let facts = archive(&dir, &[("biome-parameters/../../outside.json", b"outside")]);
        let error = match read_facts(&facts) {
            Err(error) => error,
            Ok(_) => panic!("a table climbing out of the output was read"),
        };
        assert!(error.contains("safe relative path"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_reading_refuses_an_incomplete_table_set() {
        let dir = folder("incomplete-archive");
        let facts = archive(&dir, &[("facts.json", b"{\"states\": []}")]);
        let error = match read_facts(&facts) {
            Err(error) => error,
            Ok(_) => panic!("an archive without the baseline tables was read"),
        };
        assert!(error.contains("not a complete preparation"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_facts_archive_that_unpacks_to_too_much_is_refused() {
        let dir = folder("too-much");
        let resources = preparation("too-much-prep", "c");
        let facts = dir.join("facts.zip");
        pack_facts(&resources, &facts, &empty_log).unwrap();
        let read = read_facts(&facts).unwrap();
        let mut zip = crate::open_zip(&facts).unwrap();
        let total: u64 = read
            .files
            .iter()
            .map(|(name, _)| zip.by_name(name).unwrap().size())
            .sum();
        assert!(verify(&mut zip, &read, total).is_ok());
        let error = verify(&mut zip, &read, total - 1).unwrap_err();
        assert!(error.contains("tables are over"), "{error}");

        // An index of spaces is small in the archive.
        let padded = dir.join("padded.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&padded).unwrap());
        zip.start_file(INDEX, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&vec![b' '; MAX_INDEX as usize + 1]).unwrap();
        zip.finish().unwrap();
        assert!(fs::metadata(&padded).unwrap().len() < 1 << 20);
        let error = read_facts(&padded).err().unwrap();
        assert_eq!(error, format!("{INDEX} is over 16 MiB unpacked"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn assemble_refuses_a_damaged_archive() {
        let dir = folder("damaged");
        let client = dir.join("client.jar");
        let client_sha = client_jar(&client);
        let resources = preparation("damaged-prep", &client_sha);
        let index = asset_index(&dir);
        let facts = dir.join("facts.zip");
        pack_facts(&resources, &facts, &empty_log).unwrap();
        // The same archive with one table's bytes changed, its index kept.
        let mut original = crate::open_zip(&facts).unwrap();
        let names = crate::zip_names(&original).unwrap();
        let mut entries: Vec<(String, Vec<u8>)> = names
            .into_iter()
            .map(|name| {
                let data = crate::zip_bytes(&mut original, &name).unwrap();
                (name, data)
            })
            .collect();
        entries.sort();
        let damaged = dir.join("damaged.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&damaged).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, mut data) in entries {
            if name == "facts.json" {
                data.push(b' ');
            }
            zip.start_file(name.as_str(), options).unwrap();
            zip.write_all(&data).unwrap();
        }
        zip.finish().unwrap();
        let out = dir.join("out");
        let sources = Sources {
            facts: &damaged,
            client_jar: &client,
            asset_index: &index,
            assets_dir: None,
        };
        let error = assemble(&sources, &out, &empty_log, &empty_progress).unwrap_err();
        assert!(
            error.contains("not the table the facts index names"),
            "{error}"
        );
        assert!(!out.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn members_an_index_does_not_name_are_found_in_a_large_one() {
        // As many as an index of `MAX_INDEX` can name: comparing each with each took minutes.
        let expected: Vec<String> = (0..160_000)
            .map(|i| format!("worldgen/blocks/{i:06}.json"))
            .collect();
        assert_eq!(unnamed(&expected, &expected), "");
        let mut members = expected.clone();
        members.extend(["a".into(), "b".into()]);
        members.sort();
        assert_eq!(unnamed(&members, &expected), "a, b");
        let extra: Vec<String> = (10..25).map(|i| i.to_string()).collect();
        assert_eq!(
            unnamed(&extra, &expected),
            "10, 11, 12, 13, 14, 15, 16, 17, 18, 19 and 5 more"
        );
    }
}
