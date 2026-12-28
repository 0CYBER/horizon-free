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
    fn read(root: &'a Path) -> Result<Self, String> {
        let generic = loops::collect(root)?
            .iter()
            .map(|l| functions::key(&l.generic_target()))
            .collect();
        Ok(Self {
            root,
            index: functions::index(root, &generic)?,
        })
    }
}

// Compare each side with the author's pin. A pre-existing failure, or one
// we couldn't verify, must never be attributed to this PR.
fn change(n: &Native, pin: &Build, base: &Build, head: &Build) -> Result<Option<String>, ()> {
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
        Err(Refusal::Unverified(_) | Refusal::Unsupported) => return Err(()),
    };
    match check(base) {
        Ok(()) => Ok(Some(reason)),
        Err(Refusal::Unverified(_) | Refusal::Unsupported) => Err(()),
        Err(_) => Ok(None),
    }
}

fn main() -> Result<(), String> {
    let work = std::env::args_os()
        .nth(1)
        .ok_or("expected a comparison directory")?;
    let work = Path::new(&work);
    let mut groups = BTreeMap::<String, Vec<(String, Native)>>::new();
    let mut unknown = 0;
    for entry in std::fs::read_dir(work.join("mods")).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let Ok(m) = Manifest::read_file(&path) else {
            unknown += 1;
            continue;
        };
        let Some(n) = m.native else { continue };
        if n.game != VERSION_ID
            || (n.mixin.is_empty() && n.module.is_empty() && n.bridge.is_empty())
        {
            continue;
        }
        if !m.internals.is_empty() || !n.state.is_empty() || !n.r#loop.is_empty() {
            unknown += 1;
            continue;
        }
        groups.entry(n.horizon.clone()).or_default().push((m.id, n));
    }
    let base_root = work.join("base");
    let base = Build::read(&base_root)?;
    let head = Build::read(Path::new("."))?;
    let mut checked = 0;
    let mut lost = Vec::new();
    for (sha, mods) in groups {
        let path = work.join("pins").join(sha);
        let Ok(pin) = Build::read(&path) else {
            unknown += mods.len();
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
                Err(()) => unknown += 1,
            }
        }
    }
    println!(
        "Compared {checked} patch manifests. Unchecked: {unknown}. Newly refused: {}.",
        lost.len()
    );
    lost.sort();
    for line in lost {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_platform::mod_build::api_gen::functions::Function;
    use sha2::{Digest, Sha256};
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
