use super::*;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new(game: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "internals-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let fixture = Self(root);
        fixture.put(
            "crates/horizon-client/Cargo.toml",
            "[package]\nname = 'horizon-client'\nversion = '0.1.0'\n",
        );
        fixture.put("crates/horizon-client/src/lib.rs", "mod game; mod entry;\n");
        fixture.put("crates/horizon-client/src/game.rs", game);
        fixture.put("crates/horizon-client/src/entry.rs", "fn start() {}\n");
        fixture
    }
    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn game(&self) -> String {
        fs::read_to_string(self.0.join("crates/horizon-client/src/game.rs")).unwrap()
    }
    fn lower(&self) {
        self.put(
            "crates/lower/Cargo.toml",
            "[package]\nname = 'lower'\nversion = '0.1.0'\n",
        );
        self.put("crates/lower/src/lib.rs", "mod hidden;\n");
        self.put(
            "crates/lower/src/hidden.rs",
            "#[path = \"other.rs\"] mod inner;\nfn sibling() {}\n",
        );
        self.put(
            "crates/lower/src/other.rs",
            "struct Thing(u32); impl Thing { fn run(&self) {} fn unrelated(&self) {} }\n",
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// The list reads outlines and the staged copy whole files; both see what the source says.
#[test]
fn unusual_spellings_are_listed_as_they_are_staged() {
    let fixture = Fixture::new(
        "mod leaf;\n#[path = \"child.rs\"] mod q\u{301};\nfn takes(_: horizon_lower::Count) {}\n",
    );
    fixture.put(
        "crates/horizon-client/src/game/leaf.rs",
        "# ![cfg(feature = \"extra\")]\nfn helper() {}\n",
    );
    fixture.put("crates/horizon-client/src/child.rs", "fn inner() {}\n");
    fixture.put(
        "crates/horizon-lower/Cargo.toml",
        "[package]\nname = 'horizon-lower'\nversion = '0.1.0'\n",
    );
    fixture.put(
        "crates/horizon-lower/src/lib.rs",
        "pub type Count = [u8; { const fn n() -> usize { 4 } n() }];\n",
    );
    fixture.put("crates/horizon-mod-api-gen/internals.txt", "");
    let listed = catalog(&fixture.0).unwrap();
    let entry = |path: &str| {
        let found = listed.iter().find(|entry| entry.path == path);
        found.unwrap_or_else(|| panic!("{path} is not listed"))
    };
    let helper = entry("horizon_client::game::leaf::helper");
    assert_eq!(helper.cfg, "feature = \"extra\"");
    entry("horizon_client::game::q\u{301}::inner");
    assert!(entry("horizon_lower::Count").signature.contains("{ 4 }"));
    assert_eq!(listed, widen(&fixture.0).unwrap().entries);
}

#[test]
fn catalog_is_read_only_and_staging_output_keeps_its_goldens() {
    fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut result = BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                result.extend(files(&path));
            } else {
                let bytes = fs::read(&path).unwrap();
                result.insert(path, bytes);
            }
        }
        result
    }
    let plain = Fixture::new("fn f() {}\n");
    plain.put("crates/horizon-mod-api-gen/internals.txt", "");
    let before = files(&plain.0);
    let original = catalog(&plain.0).unwrap();
    assert_eq!(files(&plain.0), before);
    let widened = widen(&plain.0).unwrap();
    assert_eq!(plain.game(), "pub fn f() {}\n");
    assert_eq!(
        serde_json::to_value(original).unwrap(),
        serde_json::to_value(widened.entries).unwrap()
    );

    let diagnostic = Fixture::new("fn f() {}\n");
    diagnostic.put("crates/horizon-mod-api-gen/internals.txt", "");
    let original = catalog(&diagnostic.0).unwrap();
    let discovered = discover(&diagnostic.0).unwrap();
    assert_eq!(
        diagnostic.game(),
        "#[deprecated(note = \"horizon-internal:fn:horizon_client::game::f\")]\npub fn f() {}\n"
    );
    assert_eq!(
        fs::read_to_string(diagnostic.0.join("crates/horizon-client/src/lib.rs")).unwrap(),
        "#![allow(deprecated)]\nmod game; mod entry;\n"
    );
    assert_eq!(
        serde_json::to_value(original).unwrap(),
        serde_json::to_value(discovered.entries).unwrap()
    );
}

#[test]
fn file_inner_conditions_filter_files_and_internals() {
    let fixture = Fixture::new("mod test_only; mod optional; mod runtime;");
    fixture.put(
        "crates/horizon-client/src/game/test_only.rs",
        "#![cfg(test)]\nmod missing; struct Hidden(u32); fn test_helper() {}",
    );
    fixture.put(
        "crates/horizon-client/src/game/optional.rs",
        "#![cfg(feature = \"extra\")]\nfn optional_helper() {}",
    );
    fixture.put("crates/horizon-client/src/game/runtime.rs", "fn live() {}");
    let src = fixture.0.join("crates/horizon-client/src");
    for every_build in [false, true] {
        let files = crate::source::game_files(&src, every_build).unwrap();
        assert!(
            !files
                .iter()
                .any(|file| file.module.ends_with("::test_only"))
        );
        assert!(files.iter().any(|file| file.module.ends_with("::runtime")));
        let optional = files
            .iter()
            .find(|file| file.module.ends_with("::optional"));
        if every_build {
            assert!(optional.is_none());
        } else {
            assert_eq!(optional.unwrap().cfg, ["feature = \"extra\""]);
        }
    }
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    assert!(
        !entries
            .iter()
            .any(|entry| entry.path.contains("::test_only::"))
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.path.ends_with("::runtime::live"))
    );
    let optional = entries
        .iter()
        .find(|entry| entry.path.ends_with("::optional::optional_helper"))
        .unwrap();
    assert_eq!(optional.cfg, "feature = \"extra\"");
}

#[test]
fn game_area_moves_preserve_internals_and_modules() {
    let source = "struct Game; mod feature;";
    let module = "use super::Game; impl Game { fn action(&self) -> u8 { 7 } }";
    let before = Fixture::new(source);
    before.put("crates/horizon-client/src/game/feature.rs", module);
    let after =
        Fixture::new("struct Game;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/game_modules.rs\"));");
    after.put("crates/horizon-client/src/game/runtime/.game-area", "");
    after.put(
        "crates/horizon-client/src/game/runtime/feature.rs",
        "include!(\"feature/shared.rs\");",
    );
    after.put(
        "crates/horizon-client/src/game/runtime/feature/shared.rs",
        module,
    );
    fn modules(root: &Path) -> BTreeSet<String> {
        crate::source::game_files(&root.join("crates/horizon-client/src"), true)
            .unwrap()
            .into_iter()
            .map(|file| file.module)
            .collect()
    }
    assert_eq!(modules(&before.0), modules(&after.0));
    assert_eq!(
        widen_with(&before.0, &[]).unwrap().entries,
        widen_with(&after.0, &[]).unwrap().entries
    );
    assert!(after.game().contains("pub mod feature;"));
    assert!(!after.game().contains("game_modules.rs"));
}

#[test]
fn materialized_game_modules_survive_source_tree_relocation() {
    let mut fixture = Fixture::new(
        "struct Game;\nmod native_hooks;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/game_modules.rs\"));",
    );
    fixture.put("crates/horizon-client/src/game/runtime/.game-area", "");
    fixture.put(
        "crates/horizon-client/src/game/runtime/feature.rs",
        "use super::Game; impl Game { fn action(&self) {} }",
    );
    fixture.put("crates/horizon-client/src/game/native_hooks/mod.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/native_hook_modules.rs\"));\ninclude!(\"shared.rs\");");
    fixture.put(
        "crates/horizon-client/src/game/native_hooks/shared.rs",
        "struct State;",
    );
    fixture.put(
        "crates/horizon-client/src/game/native_hooks/area.rs",
        "use super::super::Game; impl Game { fn native_action(&self) {} }",
    );
    fixture.put("crates/horizon-client/src/game/network/.game-area", "");
    fixture.put("crates/horizon-client/src/game/network/lan_actions/mod.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/lan_action_modules.rs\"));\ninclude!(\"shared.rs\");");
    fixture.put(
        "crates/horizon-client/src/game/network/lan_actions/shared.rs",
        "struct GuestState;",
    );
    fixture.put(
        "crates/horizon-client/src/game/network/lan_actions/turns.rs",
        "use crate::game::Game; impl Game { fn guest_action(&self) {} }",
    );
    let before = widen_with(&fixture.0, &[]).unwrap().entries;
    let moved = fixture.0.with_extension("relocated");
    fs::rename(&fixture.0, &moved).unwrap();
    fixture.0 = moved;
    let files =
        crate::source::game_files(&fixture.0.join("crates/horizon-client/src"), true).unwrap();
    assert!(files.iter().all(|file| file.path.starts_with(&fixture.0)));
    let modules: BTreeSet<_> = files.iter().map(|file| file.module.as_str()).collect();
    assert!(modules.contains("horizon_client::game::feature"));
    assert!(modules.contains("horizon_client::game::native_hooks::area"));
    assert!(modules.contains("horizon_client::game::lan_actions::turns"));
    assert_eq!(before, widen_with(&fixture.0, &[]).unwrap().entries);
}

fn shapes_fixture(game: &str) -> Fixture {
    let fixture = Fixture::new(game);
    fixture.put(
        "crates/horizon-client/Cargo.toml",
        "[package]\nname = 'horizon-client'\nversion = '0.1.0'\n[dependencies]\nhorizon-items = { path = '../horizon-items' }\n",
    );
    fixture.put(
        "crates/horizon-items/Cargo.toml",
        "[package]\nname = 'horizon-items'\nversion = '0.1.0'\n[lib]\npath = 'src/items.rs'\n",
    );
    fixture.put(
        "crates/horizon-items/src/items.rs",
        "mod item_stack; mod kinds; pub use item_stack::ItemStack;\n",
    );
    fixture.put(
        "crates/horizon-items/src/item_stack.rs",
        r#"use super::kinds::Kind as StackKind;
/// Source docs are not part of the shape.
#[derive(Clone)]
pub(crate) struct ItemStack { #[allow(dead_code)] kind: StackKind }
"#,
    );
    fixture.put(
        "crates/horizon-items/src/kinds.rs",
        "#[cfg(feature = \"extra\")]\nenum Kind { Empty, Count(#[allow(dead_code)] u32) }\n",
    );
    fixture
}

#[test]
#[ignore = "daily"]
fn discovery_keeps_the_catalog_and_normal_output_and_reports_compiler_uses() {
    let game = "struct Thing { field: u32 }\nimpl Thing { fn method(&self) -> u32 { self.field } }\nfn free() {}\n";
    let normal = Fixture::new(game);
    let repeat = Fixture::new(game);
    let discovery = Fixture::new(game);
    for fixture in [&normal, &repeat, &discovery] {
        fixture.put(
            "crates/horizon-client/src/lib.rs",
            "pub mod game; mod entry;\n",
        );
        fixture.put(
            "crates/lower/Cargo.toml",
            "[package]\nname='lower'\nversion='0.1.0'\n",
        );
        fixture.put("crates/lower/src/lib.rs", "pub fn direct() {}\n");
    }
    let lists = [("internals.txt", "lower::direct".into())];
    let expected = widen_with(&normal.0, &lists).unwrap();
    let ordinary = widen_mode(&repeat.0, &lists, false).unwrap();
    let marked = widen_mode(&discovery.0, &lists, true).unwrap();
    assert_eq!(expected.entries, marked.entries);
    assert_eq!(
        serde_json::to_vec(&expected.entries).unwrap(),
        serde_json::to_vec(&ordinary.entries).unwrap()
    );
    assert_eq!(normal.game(), repeat.game());
    assert!(!normal.game().contains("horizon-internal:"));
    assert!(
        discovery
            .game()
            .contains("horizon-internal:field:horizon_client::game::Thing::field")
    );
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/isync-rustc-fixture")
        .join(std::process::id().to_string());
    fs::create_dir_all(&out).unwrap();
    let library = out.join("libhorizon_client.rlib");
    let compiled = std::process::Command::new("rustc")
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--crate-name=horizon_client",
            "--error-format=json",
        ])
        .arg(discovery.0.join("crates/horizon-client/src/lib.rs"))
        .arg("-o")
        .arg(&library)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&compiled.stderr)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .any(|message| message["code"]["code"] == "deprecated"),
        "game must suppress its own deprecations"
    );
    let lower = out.join("liblower.rlib");
    let compiled = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--crate-name=lower"])
        .arg(discovery.0.join("crates/lower/src/lib.rs"))
        .arg("-o")
        .arg(&lower)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let mod_source = out.join("mod.rs");
    fs::write(&mod_source, "use horizon_client::game::*; macro_rules! run { ($t:expr) => { $t.method() } } pub fn uses(t: &Thing) -> u32 { free(); lower::direct(); run!(t) + t.field }").unwrap();
    let checked = std::process::Command::new("rustc")
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--crate-name=example",
            "--emit=metadata",
            "--error-format=json",
            "--extern",
        ])
        .arg(format!("horizon_client={}", library.display()))
        .arg("--extern")
        .arg(format!("lower={}", lower.display()))
        .arg(&mod_source)
        .arg("-o")
        .arg(out.join("mod.rmeta"))
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let messages = String::from_utf8(checked.stderr).unwrap();
    for note in [
        "struct:horizon_client::game::Thing",
        "field:horizon_client::game::Thing::field",
        "method:horizon_client::game::Thing::method",
        "fn:horizon_client::game::free",
        "fn:lower::direct",
    ] {
        assert!(
            messages.contains(&format!("horizon-internal:{note}")),
            "{note}: {messages}"
        );
    }
    fs::remove_dir_all(out).unwrap();
}

#[test]
#[ignore = "daily"]
fn staged_signatures_expose_private_types_and_traits() {
    let fixture = shapes_fixture("struct Game;\n");
    fixture.put("crates/horizon-items/src/items.rs",
        "struct Hidden; trait Screen { type Page; } fn hidden() -> Hidden { Hidden } fn screen(_: &dyn Screen<Page = Hidden>) {}\n");
    widen_with(
        &fixture.0,
        &[(
            "internals.txt",
            "horizon_items::hidden\nhorizon_items::screen\n".into(),
        )],
    )
    .unwrap();
    let staged = fs::read_to_string(fixture.0.join("crates/horizon-items/src/items.rs")).unwrap();
    assert!(staged.contains("pub struct Hidden"), "{staged}");
    assert!(staged.contains("pub trait Screen"), "{staged}");
    assert!(staged.contains("pub fn hidden"), "{staged}");
    let output = fixture.0.join("staged.rlib");
    let compile = |source: &str| {
        let path = fixture.0.join("visibility.rs");
        fs::write(&path, source).unwrap();
        std::process::Command::new("rustc")
            .args([
                "--crate-type=lib",
                "--edition=2024",
                "-Dprivate_interfaces",
                "-Adead_code",
            ])
            .arg(path)
            .arg("-o")
            .arg(&output)
            .output()
            .unwrap()
    };
    assert!(compile(&staged).status.success());
    let mutant = staged.replace("pub struct Hidden", "struct Hidden");
    let refused = compile(&mutant);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("more private"));
}

#[test]
fn selected_lower_method_and_its_modules_and_receiver_become_reachable() {
    let fixture = Fixture::new("struct Game;\n");
    fixture.lower();
    let result = widen_with(
        &fixture.0,
        &[(
            "internals.txt",
            "# list\nlower::hidden::inner::Thing::run\n".into(),
        )],
    )
    .unwrap();
    let read = |path| fs::read_to_string(fixture.0.join(path)).unwrap();
    assert_eq!(read("crates/lower/src/lib.rs"), "pub mod hidden;\n");
    assert_eq!(
        read("crates/lower/src/hidden.rs"),
        "#[path = \"other.rs\"] pub mod inner;\nfn sibling() {}\n"
    );
    assert_eq!(
        read("crates/lower/src/other.rs"),
        "pub struct Thing(u32); impl Thing { pub fn run(&self) {} fn unrelated(&self) {} }\n"
    );
    assert!(
        result
            .entries
            .iter()
            .any(|entry| entry.path == "lower::hidden::inner::Thing::run")
    );
    assert!(
        !result
            .entries
            .iter()
            .any(|entry| entry.path.contains("unrelated") || entry.path.contains("sibling"))
    );
}

#[test]
#[ignore = "daily"]
fn listed_function_module_helpers_compile_from_outside() {
    let fixture = Fixture::new("struct Game;\n");
    fixture.lower();
    fixture.put("crates/lower/src/hidden.rs", "const VALUE: u32 = 5; fn helper() -> u32 { 7 } #[horizon_mod_api_macros::replaceable] fn listed() -> u32 { VALUE + helper() }\n");

    widen_with(&fixture.0, &[]).unwrap();
    // This standalone rustc fixture has no Cargo dependencies; the marker is a no-op.
    let file = fixture.0.join("crates/lower/src/hidden.rs");
    fs::write(
        &file,
        fs::read_to_string(&file)
            .unwrap()
            .replace("#[horizon_mod_api_macros::replaceable]", ""),
    )
    .unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("fnr-lower-external-{}", std::process::id()));
    fs::create_dir_all(&out).unwrap();
    let result = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=rlib", "--crate-name=lower"])
        .arg(fixture.0.join("crates/lower/src/lib.rs"))
        .arg("--out-dir")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let copied = out.join("copied.rs");
    fs::write(
        &copied,
        "pub fn copied() -> u32 { lower::hidden::VALUE + lower::hidden::helper() }",
    )
    .unwrap();
    let result = std::process::Command::new("rustc")
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--emit=metadata",
            "-Dwarnings",
            "--extern",
        ])
        .arg(format!("lower={}", out.join("liblower.rlib").display()))
        .arg(&copied)
        .arg("--out-dir")
        .arg(&out)
        .output()
        .unwrap();
    fs::remove_dir_all(out).unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// A crate whose module `parts` holds an `impl` of a type that `hidden`, listed as a whole for
/// its marked function, declares.
fn split_impl(hidden: &str, parts: &str) -> Fixture {
    let fixture = Fixture::new("struct Game;\n");
    fixture.put(
        "crates/horizon-lower/Cargo.toml",
        "[package]\nname = 'horizon-lower'\nversion = '0.1.0'\n",
    );
    fixture.put(
        "crates/horizon-lower/src/lib.rs",
        "mod hidden; pub mod other;\n",
    );
    fixture.put(
        "crates/horizon-lower/src/other.rs",
        "pub struct Thing; pub struct Size;\n",
    );
    fixture.put(
        "crates/horizon-lower/src/hidden.rs",
        &format!("#[horizon_mod_api_macros::replaceable] fn listed() {{}}\n{hidden}"),
    );
    fixture.put("crates/horizon-lower/src/hidden/parts.rs", parts);
    fixture
}

const PARTS: &str = "horizon_lower::hidden::parts::";

const KEPT: &str = "use crate::other::Size;\n#[cfg(windows)] use crate::other::Size as String;\nstruct Thing<'a>(&'a u32);\nimpl<'a> Thing<'a> { fn new(x: &'a u32) -> Self { Self(x) } }\n";
const MOVED: &str = "impl Thing<'_> { fn size(&self, _: &Size) -> u32 { *self.0 } fn named(&self, _: &String) {} }\n";

/// `KEPT` with `MOVED` in a module of its own, widened, and the entries it lists.
fn moved_impl() -> (Fixture, Vec<Internal>) {
    let fixture = split_impl(
        &format!("{KEPT}mod parts;\n"),
        r#"use super::*; include!("methods.rs");"#,
    );
    fixture.put("crates/horizon-lower/src/hidden/methods.rs", MOVED);
    let list = [("internals.txt", format!("{PARTS}Thing\n"))];
    let pass = Pass {
        listing: true,
        ..Pass::default()
    };
    let listed = collect(&fixture.0, &list, pass).unwrap().entries;
    let entries = widen_with(&fixture.0, &list).unwrap().entries;
    assert_eq!(listed.into_values().collect::<Vec<_>>(), entries);
    (fixture, entries)
}

#[test]
fn an_impl_moved_to_another_module_keeps_its_entries() {
    let before = split_impl(&format!("{KEPT}{MOVED}"), "");
    let before = widen_with(&before.0, &[]).unwrap().entries;
    let (_after, mut entries) = moved_impl();
    assert!(
        entries
            .iter()
            .any(|entry| entry.path == "horizon_lower::hidden::Thing<'_>::size")
    );
    // The parent's conditional import is read as it is for a method that stands there.
    assert!(entries.iter().any(|entry| {
        entry
            .refs
            .get("String")
            .is_some_and(|to| to.ends_with("::Size"))
    }));
    entries.retain(|entry| entry.path != "horizon_lower::hidden::parts");
    assert_eq!(before, entries);
}

#[test]
#[ignore = "daily"]
fn a_method_moved_to_another_module_compiles_from_outside() {
    let (after, _) = moved_impl();
    // As a mod reaches it: the declared method's type, re-exported from the staged crate.
    let file = after.0.join("crates/horizon-lower/src/hidden.rs");
    let staged = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        staged.replace("#[horizon_mod_api_macros::replaceable]", ""),
    )
    .unwrap();
    let user = after.0.join("user.rs");
    fs::write(&user, "pub use horizon_lower::hidden::Thing;\npub fn uses(size: &horizon_lower::other::Size) -> u32 { Thing::new(&3).size(size) }\n").unwrap();
    for (source, name) in [
        (
            after.0.join("crates/horizon-lower/src/lib.rs"),
            "horizon_lower",
        ),
        (user, "user"),
    ] {
        let result = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
            .args(["--crate-name", name, "-L"])
            .arg(&after.0)
            .arg("--extern=horizon_lower")
            .args(if name == "user" {
                &["-Dwarnings"][..]
            } else {
                &[]
            })
            .arg(source)
            .arg("--out-dir")
            .arg(&after.0)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{error}");
    }
}

#[test]
fn an_impl_that_is_no_plain_file_split_is_refused() {
    let refused = |hidden: &str, parts: &str, error: &str| {
        let module = if hidden.contains("mod parts") {
            ""
        } else {
            "mod parts;"
        };
        let fixture = split_impl(&format!("{hidden}\n{module}\n"), parts);
        let list = [("internals.txt", format!("{PARTS}Thing\n"))];
        let result = widen_with(&fixture.0, &list).map(|widened| widened.entries.len());
        assert!(
            result.as_ref().is_err_and(|e| e.contains(error)),
            "{parts}: {result:?}"
        );
    };
    let thing = "struct Thing; struct Size;";
    let run = "impl Thing { fn run(&self) {} }";
    for (parts, error) in [
        // The type under another name, beside another type of its name.
        (
            "use super::*; use super::Thing as Owner; use crate::other::Thing; impl Owner { fn compare(&self, _: Thing) {} }",
            "item not found",
        ),
        // The type or an argument may be another one, on some systems.
        (
            "use super::*; #[cfg(windows)] use crate::other::Thing; impl Thing { fn run(&self) {} }",
            "`Thing` is not taken from",
        ),
        (
            "use super::*; #[cfg(windows)] use crate::other::Size; impl Thing { fn fit(&self, _: [Size; 2]) {} }",
            "`Size` is not taken from",
        ),
        (
            "use super::*; use crate::other::Thing as r#Thing; impl Thing { fn run(&self) {} }",
            "`Thing` is not taken from",
        ),
        (
            "#![cfg(windows)] use super::*; impl Thing { fn run(&self) {} }",
            "starts with a `#![cfg]`",
        ),
        (
            "#![cfg(test)] use super::*; impl Thing { fn run(&self) {} }",
            "starts with a `#![cfg]`",
        ),
        (
            "use super::*; struct Size; impl Thing { fn fit(&self, _: Size) {} }",
            "`Size` is not taken from",
        ),
        (
            "use super::*; impl Thing { fn fit(&self, _: super::Size) {} }",
            "`super` is not taken from",
        ),
        (
            "use super::*; impl Thing { fn fit(&self, _: size!()) {} }",
            "`size!` is not taken from",
        ),
        (
            "use super::*; use crate::other::*; impl Thing { fn run(&self) {} }",
            "no other glob",
        ),
        ("impl super::Thing { fn run(&self) {} }", "no other glob"),
        (
            "use super::*; make_types!(); impl Thing { fn run(&self) {} }",
            "a macro",
        ),
        (
            "use super::*; impl super::Thing { fn run(&self) {} }",
            "without a path",
        ),
        ("use super::*; impl Thing {}", "adds nothing"),
        (
            "use super::*; impl Thing { #[cfg(test)] fn run(&self) {} }",
            "adds nothing",
        ),
    ] {
        refused(thing, parts, error);
    }
    let run = format!("use super::*; {run}");
    // Two specializations would share one path.
    refused(
        "use crate::other::Size; struct Thing<T>(T); impl Thing<Size> { fn run(&self) {} }",
        "use super::*; impl Thing<u8> { fn run(&self) {} }",
        "type arguments",
    );
    refused(
        &format!("{thing} impl Thing {{ fn run(&self) {{}} }}"),
        &run,
        "listed already",
    );
    refused(
        &format!("struct Thing; mod parts {{ {run} }}"),
        &run,
        "inline module",
    );
    refused("#[cfg(windows)] struct Thing;", &run, "depends on a cfg");
    refused("use crate::other::Thing;", &run, "not a listed struct");
}

#[test]
fn marked_replaceable_functions_are_widened() {
    let fixture = Fixture::new("struct Game;\n");
    fixture.lower();
    let file = fixture.0.join("crates/lower/src/other.rs");
    let text = fs::read_to_string(&file)
        .unwrap()
        .replace("fn run", "#[horizon_mod_api_macros::replaceable] fn run");
    fs::write(file, text).unwrap();
    let result = widen_with(&fixture.0, &[]).unwrap();
    assert!(
        result
            .entries
            .iter()
            .any(|entry| entry.path == "lower::hidden::inner::Thing::run")
    );
    assert!(
        fs::read_to_string(fixture.0.join("crates/lower/src/other.rs"))
            .unwrap()
            .contains("pub fn run")
    );
}

#[test]
fn a_marked_function_widens_the_fragments_its_module_includes() {
    let fixture = Fixture::new("struct Game;\n");
    fixture.lower();
    fixture.put(
        "crates/lower/src/hidden.rs",
        "#[horizon_mod_api_macros::replaceable] fn sibling() {}\ninclude!(\"hidden/sensor.rs\");\n",
    );
    fixture.put("crates/lower/src/hidden/sensor.rs", "fn sense() {}\n");
    let result = widen_with(&fixture.0, &[]).unwrap();
    assert!(
        result
            .entries
            .iter()
            .any(|entry| entry.path == "lower::hidden::sense")
    );
    assert!(
        fs::read_to_string(fixture.0.join("crates/lower/src/hidden/sensor.rs"))
            .unwrap()
            .contains("pub fn sense")
    );
}

#[test]
fn ineligible_marker_is_an_error_and_does_not_write_sources() {
    let fixture = Fixture::new("struct Game;\n");
    fixture.lower();
    fixture.put(
        "crates/lower/src/other.rs",
        "#[horizon_mod_api_macros::replaceable] const fn missing() {} ",
    );
    let error = widen_with(&fixture.0, &[("internals.txt", "# one\n# two\n".into())]).unwrap_err();
    assert!(
        error
            .replace('\\', "/")
            .contains("#[horizon_mod_api_macros::replaceable] on lower::hidden::inner::missing"),
        "{error}"
    );
    assert_eq!(fixture.game(), "struct Game;\n");
}

#[test]
fn signatures_track_bounds_and_types_but_not_bodies_or_docs() {
    let one = Fixture::new(
        "/// one\nstruct Game<T> where T: Copy { value: T }\nfn work() -> u32 { 1 }\n",
    );
    let two = Fixture::new(
        "/// two\nstruct Game<T> where T: Clone { value: T }\nfn work() -> u32 { 2 }\n",
    );
    let first = widen_with(&one.0, &[]).unwrap();
    let second = widen_with(&two.0, &[]).unwrap();
    let lookup = |entries: Vec<Internal>| {
        entries
            .into_iter()
            .map(|entry| (entry.path.clone(), entry))
            .collect::<BTreeMap<_, _>>()
    };
    let (first, second) = (lookup(first.entries), lookup(second.entries));
    assert_ne!(
        first["horizon_client::game::Game"].hash,
        second["horizon_client::game::Game"].hash
    );
    assert_eq!(
        first["horizon_client::game::work"],
        second["horizon_client::game::work"]
    );
}

#[test]
fn manifest_is_sorted_deterministic_and_independent_of_visibility() {
    let game = "pub struct Game;\nimpl Game { pub fn z(&self) {} fn a(&self) {} }\n";
    let one = Fixture::new(game);
    let two = Fixture::new(game);
    let first = widen_with(&one.0, &[]).unwrap();
    let second = widen_with(&two.0, &[]).unwrap();
    assert_eq!(
        serde_json::to_string(&first.entries).unwrap(),
        serde_json::to_string(&second.entries).unwrap()
    );
    assert!(
        first
            .entries
            .windows(2)
            .all(|pair| pair[0].path < pair[1].path)
    );
    let again = widen_with(&one.0, &[]).unwrap();
    assert_eq!(first.entries, again.entries);
    assert!(again.changed.is_empty());
}

fn by_key(entries: &[Internal]) -> BTreeMap<(String, &'static str, String), String> {
    entries
        .iter()
        .map(|e| ((e.path.clone(), e.kind, e.cfg.clone()), e.hash.clone()))
        .collect()
}

#[test]
fn a_field_and_a_method_of_one_name_are_both_listed() {
    let fixture = Fixture::new(
        "struct Round { listening: bool }\nimpl Round { fn listening(&self) -> bool { self.listening } }\n",
    );
    let entries = by_key(&widen_with(&fixture.0, &[]).unwrap().entries);
    let path = "horizon_client::game::Round::listening".to_owned();
    assert!(entries.contains_key(&(path.clone(), "field", String::new())));
    assert!(entries.contains_key(&(path, "method", String::new())));
}

#[test]
fn a_method_fingerprint_follows_its_impl_bounds_but_not_trait_docs() {
    let hashes = |game: &str| by_key(&widen_with(&Fixture::new(game).0, &[]).unwrap().entries);
    let key = |path: &str, kind| (format!("horizon_client::game::{path}"), kind, String::new());
    let loose = hashes(
        "struct Slots<K>(K);\nimpl<K: PartialEq> Slots<K> { fn new(k: K) -> Self { Self(k) } }\ntrait Ctl {\n    /// One.\n    fn go(&self);\n}\n",
    );
    let tight = hashes(
        "struct Slots<K>(K);\nimpl<K: PartialEq + Clone> Slots<K> { fn new(k: K) -> Self { Self(k) } }\ntrait Ctl {\n    /// Two.\n    fn go(&self);\n}\n",
    );
    let new = key("Slots<K>::new", "method");
    assert_ne!(loose[&new], tight[&new]);
    let ctl = key("Ctl", "trait");
    assert_eq!(loose[&ctl], tight[&ctl]);
}

#[test]
fn guarded_alternatives_are_listed_under_their_conditions() {
    let fixture = Fixture::new(
        "mod pad {\n    #[cfg(feature = \"controllers\")]\n    mod hardware;\n    #[cfg(not(feature = \"controllers\"))]\n    mod hardware { type PadId = usize; }\n    mod nested { mod leaf; }\n}\n",
    );
    fixture.put(
        "crates/horizon-client/src/game/pad/hardware.rs",
        "type PadId = gilrs::GamepadId;\n",
    );
    fixture.put(
        "crates/horizon-client/src/game/pad/nested/leaf.rs",
        "struct Leaf;\n",
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let pad: Vec<_> = entries
        .iter()
        .filter(|e| e.path == "horizon_client::game::pad::hardware::PadId")
        .map(|e| (e.cfg.as_str(), e.signature.as_str()))
        .collect();
    assert_eq!(
        pad,
        [
            (
                "feature = \"controllers\"",
                "type PadId = gilrs :: GamepadId ;"
            ),
            ("not (feature = \"controllers\")", "type PadId = usize ;"),
        ]
    );
    assert!(
        entries
            .iter()
            .any(|e| e.path == "horizon_client::game::pad::nested::leaf::Leaf")
    );
    assert!(
        fs::read_to_string(
            fixture
                .0
                .join("crates/horizon-client/src/game/pad/hardware.rs")
        )
        .unwrap()
        .starts_with("pub type PadId")
    );
}

mod shapes_tests;
