//! Advisory comparison for published-mods.yml. The inputs are the PR merge,
//! its first parent, and pristine sources identified by the manifests' Git pins.
use horizon_platform::{
    mod_build::api_gen::{
        functions::{self, FunctionIndex},
        loops,
    },
    mod_package::{Manifest, manifest::Native},
    patch_fit::{self, Refusal},
    version::VERSION_ID,
};
use std::collections::BTreeMap;
use std::path::Path;

struct Build<'a> {
    root: &'a Path,
    index: FunctionIndex,
}

impl<'a> Build<'a> {
    fn read(root: &'a Path, file: &Path) -> Result<Self, String> {
        let data = std::fs::read(file).map_err(|e| e.to_string())?;
        let index = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        Ok(Self { root, index })
    }
}

fn index(root: &Path, file: &Path) -> Result<(), String> {
    let generic = loops::collect(root)?
        .iter()
        .map(|l| functions::key(&l.generic_target()))
        .collect();
    let mut index = functions::index(root, &generic)?;
    // Compare only inputs to patch_fit. Ordered maps make identical
    // function and module indexes byte-identical across checkouts.
    index.refused.clear();
    index.staged_exports.clear();
    index.crates.retain(|_, krate| !krate.modules.is_empty());
    let data = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    std::fs::write(file, data).map_err(|e| e.to_string())
}

// Compare each side with the author's pin. A pre-existing failure, or one
// we couldn't verify, must never be attributed to this PR.
fn change(n: &Native, pin: &Build, base: &Build, head: &Build) -> Result<Option<String>, Refusal> {
    let check = |build: &Build| {
        patch_fit::check(n, &pin.index, &build.index, |new| {
            Some(if new { build.root } else { pin.root }.to_owned())
        })
    };
    let reason = match check(head) {
        Ok(()) => return Ok(None),
        Err(Refusal::Signature(f)) => format!("function {f} changed its signature"),
        Err(Refusal::Missing(f)) => format!("function {f} is no longer a patch target"),
        Err(Refusal::Body(f)) => match patch_fit::signature_changed(
            (pin.root, &pin.index.functions[&f]),
            (head.root, &head.index.functions[&f]),
        ) {
            Some(true) => format!("function {f} changed its signature"),
            _ => format!("function {f} no longer matches its protected source"),
        },
        Err(Refusal::Site(f)) => format!("function {f} changed its patch site"),
        Err(Refusal::Module(f)) => format!("a module can no longer be added to {f}"),
        Err(reason @ (Refusal::Unverified(_) | Refusal::Unsupported)) => return Err(reason),
    };
    match check(base) {
        Ok(()) => Ok(Some(reason)),
        Err(reason @ (Refusal::Unverified(_) | Refusal::Unsupported)) => Err(reason),
        Err(_) => Ok(None),
    }
}

fn main() -> Result<(), String> {
    let work = std::env::args_os()
        .nth(1)
        .ok_or("expected a comparison directory")?;
    let work = Path::new(&work);
    if let Some(file) = std::env::args_os().nth(2) {
        if file == "--pins" {
            for (pin, group) in manifests(work)?.groups {
                for _ in group {
                    println!("{pin}");
                }
            }
            return Ok(());
        }
        return index(work, Path::new(&file));
    }
    println!("{}", compare(work)?);
    Ok(())
}

#[derive(Default)]
struct Manifests {
    groups: BTreeMap<String, Vec<(String, Native)>>,
    unsupported: usize,
    unverified: usize,
}

// Plan and report from the same declarations, so an unsupported patch
// never consumes the fetch budget or gets counted as a missing pin.
fn manifests(work: &Path) -> Result<Manifests, String> {
    let mut result = Manifests::default();
    for entry in std::fs::read_dir(work.join("mods")).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let Ok(m) = Manifest::read_file(&path) else {
            result.unverified += 1;
            continue;
        };
        let Some(n) = m.native else { continue };
        if n.game != VERSION_ID
            || (n.mixin.is_empty() && n.module.is_empty() && n.bridge.is_empty())
        {
            continue;
        }
        if !m.internals.is_empty()
            || !n.state.is_empty()
            || !n.r#loop.is_empty()
            || n.bridge.iter().any(|b| {
                b.fields.get("kind").and_then(|v| v.as_str()) != Some("INVOKE")
                    || b.fields.get("target").and_then(|v| v.as_str()).is_none()
            })
        {
            result.unsupported += 1;
            continue;
        }
        result
            .groups
            .entry(n.horizon.clone())
            .or_default()
            .push((m.id, n));
    }
    Ok(result)
}

fn compare(work: &Path) -> Result<String, String> {
    let Manifests {
        groups,
        mut unsupported,
        mut unverified,
    } = manifests(work)?;
    let mut missing = 0;
    let mut missing_pins = 0;
    let base_root = work.join("base");
    let base = Build::read(&base_root, &work.join("base.json"))?;
    let head = Build::read(Path::new("."), &work.join("head.json"))?;
    let mut checked = 0;
    let mut lost = Vec::new();
    for (sha, mods) in groups {
        let path = work.join("pins").join(sha);
        let Ok(pin) = Build::read(&path, &path.join("index.json")) else {
            missing += mods.len();
            missing_pins += 1;
            continue;
        };
        for (id, n) in mods {
            match change(&n, &pin, &base, &head) {
                Ok(reason) => {
                    checked += 1;
                    if let Some(reason) = reason {
                        lost.push(format!(
                            "This PR newly refuses a patch from {id} because {reason}."
                        ));
                    }
                }
                Err(Refusal::Unsupported) => unsupported += 1,
                Err(_) => unverified += 1,
            }
        }
    }
    let mut summary = format!(
        "Compared {checked} patch manifests. Unchecked: {} (manifests missing a snapshot: {missing}, distinct missing pins: {missing_pins}, unsupported declaration: {unsupported}, unverified: {unverified}). Newly refused: {}.",
        missing + unsupported + unverified,
        lost.len()
    );
    lost.sort();
    for line in lost {
        summary.push('\n');
        summary.push_str(&line);
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_platform::mod_build::api_gen::functions::Function;
    use sha2::{Digest, Sha256};
    #[test]
    fn missing_pins_and_unsupported_declarations_have_separate_counts() {
        let dir = std::env::temp_dir().join(format!("patch-counts-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        let data = serde_json::to_vec(&FunctionIndex::default()).unwrap();
        for file in ["base.json", "head.json"] {
            std::fs::write(dir.join(file), &data).unwrap();
        }
        let manifest = format!(
            r#"id = 'example'
name = 'Example'
version = '1'
api = '0.2'
capabilities = ['registries']
[native]
game = '{VERSION_ID}'
horizon = '{}'
mixins = '{}'
[[native.mixin]]
id = 'tick'
target = 'game::tick'
kind = 'HEAD'
helper = 'src/hook.rs'
"#,
            "a".repeat(40),
            "b".repeat(40)
        );
        std::fs::write(dir.join("mods/absent.toml"), &manifest).unwrap();
        std::fs::write(
            dir.join("mods/second.toml"),
            manifest.replace("example", "other"),
        )
        .unwrap();
        std::fs::write(
            dir.join("mods/bridge.toml"),
            manifest + "[[native.bridge]]\nid='autosave'\nkind='GET'\ntarget='game::Game'\nmember='world'\n",
        )
        .unwrap();
        let summary = compare(&dir).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            summary.contains("manifests missing a snapshot: 2, distinct missing pins: 1"),
            "{summary}"
        );
        assert!(summary.contains("unsupported declaration: 1"), "{summary}");
        assert!(summary.contains("Newly refused: 0"), "{summary}");
    }

    #[test]
    fn only_a_new_refusal_names_the_changed_function() {
        let dir = std::env::temp_dir().join(format!("patch-impact-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let build = |file: &str, text: &str| {
            std::fs::write(dir.join(file), text).unwrap();
            let mut index = FunctionIndex::default();
            index.functions.insert(
                "game::tick".into(),
                Function {
                    module: "game".into(),
                    file: file.into(),
                    span: [0, text.len()],
                    signature_hash: String::new(),
                    sha256: format!("{:x}", Sha256::digest(text)),
                },
            );
            Build { root: &dir, index }
        };
        let pin = build("pin.rs", "fn tick(x:u32) {}");
        let base = build("base.rs", "fn tick(x:u32,) { step(x); }");
        let head = build("head.rs", "fn tick(x:u64) {}");
        let manifest = format!(
            r#"id = 'test_mod'
name = 'Test'
version = '1'
api = '0.2'
capabilities = ['registries']
[native]
game = '{VERSION_ID}'
horizon = '{}'
mixins = '{}'
[[native.mixin]]
id = 'hook'
target = 'game::tick'
kind = 'HEAD'
helper = 'src/hook.rs'
"#,
            "a".repeat(40),
            "b".repeat(40)
        );
        let mut n = Manifest::parse(&manifest).unwrap().native.unwrap();
        assert_eq!(
            change(&n, &pin, &base, &head).unwrap().as_deref(),
            Some("function game::tick changed its signature")
        );
        assert_eq!(change(&n, &pin, &head, &head), Ok(None));
        assert_eq!(change(&n, &pin, &head, &base), Ok(None));
        let row = &mut n.mixin[0];
        row.kind = horizon_platform::mod_package::manifest::mixin::Kind::Overwrite;
        row.fingerprint = Some(pin.index.functions["game::tick"].sha256.clone());
        assert_eq!(
            change(&n, &pin, &pin, &head).unwrap().as_deref(),
            Some("function game::tick changed its signature")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
