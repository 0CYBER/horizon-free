//! A dedicated server's check before it opens a world saved with mods that are not loaded now
//! (arismoko/horizon#3856): opening it would remove those mods' blocks and persistent-registry
//! entries, and what they hold, for good. The server refuses, one log line per mod and a last one
//! naming the switch, unless `--allowMissingMods` or `server.toml`'s `[missing_mods] allow = true`
//! says to open it anyway (off by default). A save recording `RegistryNamespaces` whose missing
//! mods registered no blocks or persistent content (as a HUD-only wasm mod did not) is not
//! refused; legacy saves without `RegistryNamespaces` keep refusing.

use super::{Game, Result, log};
use horizon_client::save::level_mods;

/// An intentional refusal to open a world without its saved mods, not a crash.
#[derive(Debug)]
struct MissingModsRefusal(pub String);

impl std::fmt::Display for MissingModsRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MissingModsRefusal {}

/// Whether this error is the already-explained, intentional world refusal.
pub(crate) fn is_missing_mods_refusal(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<MissingModsRefusal>()
}

/// `server.toml`'s `[missing_mods]`.
#[derive(Debug, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    /// Open a world whose saved mods are missing, as `--allowMissingMods` does.
    #[serde(default)]
    allow: bool,
}

/// The section in `server.toml`'s text; the default (refuse) without it.
fn parse(text: &str) -> std::result::Result<Settings, String> {
    let mut table = toml::from_str::<toml::Table>(text).map_err(|e| e.to_string())?;
    match table.remove("missing_mods") {
        Some(section) => section
            .try_into::<Settings>()
            .map_err(|e| format!("[missing_mods]: {e}")),
        None => Ok(Settings::default()),
    }
}

/// Whether `server.toml` allows opening a world with missing mods. A section that does not read
/// stops the start.
fn allowed_by_server_toml() -> Result<bool> {
    match std::fs::read_to_string("server.toml") {
        Ok(text) => Ok(parse(&text).map_err(|e| format!("server.toml: {e}"))?.allow),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(why) => Err(format!("server.toml: {why}").into()),
    }
}

/// `f` with English as the language when none is set: a dedicated server's log is English, as
/// vanilla's is.
pub(super) fn in_english<R>(f: impl FnOnce() -> R) -> R {
    use horizon_client::lang;
    if lang::current().is_some() {
        return f();
    }
    lang::scoped(lang::Language::load(&[], "en_us"), f).0
}

/// Logs version-only changes as warnings, and refuses startup when any entry loses content
/// (missing mod or unregistered saved block or persistent-registry namespace) unless `allowed`
/// is true. A save whose recorded namespaces show a missing mod held none of that content has
/// no such entry (`level_mods::missing`).
fn handle_problems(problems: Vec<level_mods::MissingMod>, allowed: bool) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    let (missing, changed): (Vec<_>, Vec<_>) = problems
        .into_iter()
        .partition(level_mods::MissingMod::loses_content);
    if !changed.is_empty() {
        let lines = in_english(|| changed.iter().map(level_mods::describe).collect::<Vec<_>>());
        for line in &lines {
            log("WARN", line);
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    if allowed {
        let (lines, allowed) = in_english(|| {
            let lines: Vec<String> = missing.iter().map(level_mods::describe).collect();
            let plain = missing.iter().all(|m| m.plain == level_mods::Plain::All);
            let key = if plain {
                "horizon.missing_mods.server.allowed_plain"
            } else {
                "horizon.missing_mods.server.allowed"
            };
            let allowed = horizon_client::lang::tr(key, &[&level_mods::ALLOW_FLAG]);
            (lines, allowed)
        });
        for line in &lines {
            log("WARN", line);
        }
        log("WARN", &allowed);
        return Ok(());
    }
    level_mods::forget_answer();
    let mut lines = in_english(|| level_mods::refusal_lines(&missing));
    let last = lines.pop().unwrap_or_default();
    let heading = in_english(|| horizon_client::lang::get("horizon.missing_mods.title"));
    log("ERROR", &heading);
    for line in &lines {
        log("ERROR", line);
    }
    for line in last.lines() {
        log("ERROR", line);
    }
    Err(MissingModsRefusal(last).into())
}

impl Game<'_> {
    /// Refuses to open the world in `dir` while a mod it was saved with is missing (or lost its
    /// saved block or persistent-registry namespace) and no `mod_mismatch` listener resolved it,
    /// unless `flag` (`--allowMissingMods`) or `server.toml` allows it; then the same list is a
    /// warning and the world opens. A save recording `RegistryNamespaces` whose missing mods held
    /// no persistent content has no such entry and opens; legacy saves keep the check on every
    /// saved mod. Version-only changes are logged as warnings without blocking startup.
    pub(super) fn check_missing_mods(&mut self, dir: &std::path::Path, flag: bool) -> Result<()> {
        let allowed = flag || allowed_by_server_toml()?;
        let problems = self.ask_missing_mods(dir);
        handle_problems(problems, allowed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_mods_refuse_unless_allowed() {
        assert_eq!(parse("").unwrap(), Settings { allow: false });
        assert_eq!(
            parse("[combat]\nlegacy = true\n").unwrap(),
            Settings { allow: false }
        );
        assert_eq!(
            parse("[missing_mods]\n").unwrap(),
            Settings { allow: false }
        );
        assert_eq!(
            parse("[missing_mods]\nallow = true\n").unwrap(),
            Settings { allow: true }
        );
        assert!(parse("[missing_mods]\nallow = \"yes\"\n").is_err());
        assert!(parse("[missing_mods]\nopen = true\n").is_err());
    }

    #[test]
    fn version_only_changes_warn_without_refusing_while_lost_blocks_refuse() {
        let version_only = level_mods::MissingMod {
            id: "foo".into(),
            saved_version: "1.0.0".into(),
            current_version: Some("2.0.0".into()),
            code: true,
            content: false,
            blocks: false,
            registry: false,
            plain: Default::default(),
        };
        let mut outcome = None;
        let lines = super::super::capture_log(|| {
            outcome = Some(handle_problems(vec![version_only], false));
        });
        assert!(outcome.unwrap().is_ok());
        assert_eq!(lines, vec!["foo, saved with 1.0.0, now 2.0.0"]);

        let lost_blocks = level_mods::MissingMod {
            id: "machines".into(),
            saved_version: "1.0.0".into(),
            current_version: Some("2.0.0".into()),
            code: false,
            content: false,
            blocks: true,
            registry: false,
            plain: Default::default(),
        };
        let mut outcome = None;
        let lines = super::super::capture_log(|| {
            outcome = Some(handle_problems(vec![lost_blocks], false));
        });
        let err = outcome.unwrap().unwrap_err();
        assert!(is_missing_mods_refusal(err.as_ref()));
        assert!(
            lines
                .iter()
                .any(|l| l == "machines, saved with 1.0.0, now 2.0.0 (its blocks)"),
            "{lines:?}"
        );
    }

    /// Without the switch the server refuses, naming the switch, and changes nothing in the
    /// world; with it the world opens.
    #[test]
    #[ignore = "daily"]
    fn check_missing_mods_refuses_unless_allowed_and_writes_nothing() {
        use horizon_core::nbt::Tag;
        let dir = std::env::temp_dir().join(format!(
            "horizon-dedicated-missing-mod-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let gone = Tag::compound([
            ("ModId", Tag::String("gone".into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ]);
        horizon_client::save::write_dat(
            &dir.join("level.dat"),
            Tag::compound([(
                "fml",
                Tag::compound([("LoadingModList", Tag::List(vec![gone]))]),
            )]),
        )
        .unwrap();
        let before = std::fs::read(dir.join("level.dat")).unwrap();
        crate::game::native_entity_refs::tests::with_game_role(
            std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap()),
            crate::game::execution_role::ExecutionRole::DedicatedServer,
            |game| {
                let refused = game
                    .check_missing_mods(&dir, false)
                    .unwrap_err()
                    .to_string();
                assert!(refused.contains(level_mods::ALLOW_FLAG), "{refused}");
                assert!(game.check_missing_mods(&dir, true).is_ok());
            },
        );
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A legacy save with missing block states still refuses without the switch.
    #[test]
    #[ignore = "daily"]
    fn check_missing_mods_refuses_a_legacy_world_with_block_states() {
        use horizon_core::nbt::Tag;
        let dir = std::env::temp_dir().join(format!(
            "horizon-dedicated-legacy-blocks-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let gone = Tag::compound([
            ("ModId", Tag::String("gone".into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ]);
        horizon_client::save::write_dat(
            &dir.join("level.dat"),
            Tag::compound([
                (
                    "fml",
                    Tag::compound([("LoadingModList", Tag::List(vec![gone]))]),
                ),
                (
                    level_mods::COMPOUND,
                    Tag::compound([(
                        "BlockNamespaces",
                        Tag::List(vec![Tag::String("gone".into())]),
                    )]),
                ),
            ]),
        )
        .unwrap();
        let before = std::fs::read(dir.join("level.dat")).unwrap();
        crate::game::native_entity_refs::tests::with_game_role(
            std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap()),
            crate::game::execution_role::ExecutionRole::DedicatedServer,
            |game| {
                let refused = game
                    .check_missing_mods(&dir, false)
                    .unwrap_err()
                    .to_string();
                assert!(refused.contains(level_mods::ALLOW_FLAG), "{refused}");
            },
        );
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A save recording a missing content mod's data-driven registry namespace (a variant file)
    /// still refuses without the switch.
    #[test]
    #[ignore = "daily"]
    fn check_missing_mods_refuses_a_world_with_registered_content() {
        use horizon_core::nbt::Tag;
        let dir = std::env::temp_dir().join(format!(
            "horizon-dedicated-registry-content-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let gone = Tag::compound([
            ("ModId", Tag::String("gone".into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ]);
        horizon_client::save::write_dat(
            &dir.join("level.dat"),
            Tag::compound([(
                level_mods::COMPOUND,
                Tag::compound([
                    ("ContentModList", Tag::List(vec![gone])),
                    (
                        "RegistryNamespaces",
                        Tag::List(vec![Tag::String("gone".into())]),
                    ),
                    ("RegistryMods", Tag::List(vec![Tag::String("gone".into())])),
                ]),
            )]),
        )
        .unwrap();
        let before = std::fs::read(dir.join("level.dat")).unwrap();
        crate::game::native_entity_refs::tests::with_game_role(
            std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap()),
            crate::game::execution_role::ExecutionRole::DedicatedServer,
            |game| {
                let refused = game
                    .check_missing_mods(&dir, false)
                    .unwrap_err()
                    .to_string();
                assert!(refused.contains(level_mods::ALLOW_FLAG), "{refused}");
            },
        );
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A world played only with mods that registered no block or persistent content (a HUD-only
    /// wasm mod) opens without `--allowMissingMods`, warning and changing nothing.
    #[test]
    #[ignore = "daily"]
    fn check_missing_mods_opens_a_world_without_persistent_content() {
        use horizon_core::nbt::Tag;
        let dir =
            std::env::temp_dir().join(format!("horizon-dedicated-hud-mod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hud = Tag::compound([
            ("ModId", Tag::String("hud".into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ]);
        horizon_client::save::write_dat(
            &dir.join("level.dat"),
            Tag::compound([
                (
                    "fml",
                    Tag::compound([("LoadingModList", Tag::List(vec![hud.clone()]))]),
                ),
                (
                    level_mods::COMPOUND,
                    Tag::compound([
                        ("ContentModList", Tag::List(vec![hud])),
                        ("RegistryNamespaces", Tag::List(Vec::new())),
                        ("RegistryMods", Tag::List(vec![Tag::String("hud".into())])),
                    ]),
                ),
            ]),
        )
        .unwrap();
        let before = std::fs::read(dir.join("level.dat")).unwrap();
        crate::game::native_entity_refs::tests::with_game_role(
            std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap()),
            crate::game::execution_role::ExecutionRole::DedicatedServer,
            |game| assert!(game.check_missing_mods(&dir, false).is_ok()),
        );
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
