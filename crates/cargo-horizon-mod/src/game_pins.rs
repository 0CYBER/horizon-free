//! Cargo may update a seeded lock to satisfy the manifest. Resolve first, then build --locked:
//! an old mod pin is not a requirement, and a real incompatibility must not change the game line.
use horizon_addresses::CARGO_CRATES_IO_SOURCE as CRATES_IO;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

#[derive(Deserialize, Serialize)]
struct Pin {
    name: String,
    version: Version,
    source: Option<String>,
    checksum: Option<String>,
}

#[derive(Deserialize)]
struct Lock {
    package: Vec<Pin>,
}

pub(crate) struct GamePins(BTreeMap<String, Vec<Pin>>);

impl GamePins {
    /// Source builds use the API closure shipped by sdk_api_source.py. Only the game's own
    /// projects use a checkout lock; never infer one from the tool's build or Cargo's cwd.
    pub(crate) fn for_project(root: &Path) -> Result<Self, String> {
        let workspace = match crate::sdk_fetch::game_tree(root)? {
            Some(tree) => tree,
            None => crate::sdk_fetch::prepared_sdk(root)?.dir.join("api"),
        };
        let path = workspace.join("Cargo.lock");
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text)
    }

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let lock: Lock = toml::from_str(text).map_err(|e| format!("game Cargo.lock: {e}"))?;
        let mut lines = BTreeMap::<String, Vec<Pin>>::new();
        for pin in lock.package {
            if pin.source.as_deref() == Some(CRATES_IO) {
                let checksum = pin.checksum.as_deref().unwrap_or_default();
                if checksum.len() != 64 || !checksum.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!(
                        "game Cargo.lock: invalid checksum for {}",
                        pin.name
                    ));
                }
                lines.entry(pin.name.clone()).or_default().push(pin);
            }
        }
        Ok(Self(lines))
    }

    /// Cargo unifies versions up to the first nonzero component, including 0.x and 0.0.x.
    fn shared(&self, name: &str, version: &Version, source: Option<&str>) -> Option<&Pin> {
        if source != Some(CRATES_IO) {
            return None;
        }
        self.0.get(name)?.iter().find(|pin| {
            let game = &pin.version;
            game.major == version.major
                && (game.major != 0
                    || (game.minor == version.minor
                        && (game.minor != 0 || game.patch == version.patch)))
        })
    }

    pub(crate) fn seed(&self, project: &Path) -> Result<String, String> {
        let own = match fs::read_to_string(project) {
            Ok(text) => {
                toml::from_str::<Lock>(&text)
                    .map_err(|e| format!("{}: {e}", project.display()))?
                    .package
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", project.display())),
        };
        // Cargo's short dependency references are relative to one lock's set of packages. Seed
        // only identities and checksums; Cargo reconstructs edges from the staged manifests.
        #[derive(Serialize)]
        struct Seed<'a> {
            version: u32,
            package: Vec<&'a Pin>,
        }
        let mut package: Vec<_> = self.0.values().flatten().collect();
        for pin in &own {
            if let Some(game) = self.shared(&pin.name, &pin.version, pin.source.as_deref()) {
                if pin.version == game.version && pin.checksum != game.checksum {
                    return Err(format!(
                        "{}: checksum disagrees with the game for {} {}",
                        project.display(),
                        pin.name,
                        pin.version
                    ));
                }
            } else if pin.source.is_some() {
                package.push(pin);
            }
        }
        toml::to_string(&Seed {
            version: 4,
            package,
        })
        .map_err(|e| e.to_string())
    }

    /// `mods` maps the staged Cargo package names to the ids authors know, even when renamed.
    pub(crate) fn resolve(
        &self,
        mut cargo: Command,
        target: &str,
        mods: &[(&str, &str)],
    ) -> Result<(), String> {
        let result = cargo
            .args(["--format-version", "1", "--filter-platform", target])
            .output()
            .map_err(|e| format!("cargo metadata: {e}"))?;
        let ids = || {
            mods.iter()
                .map(|&(_, id)| id)
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !result.status.success() {
            return Err(format!(
                "{}: {}",
                ids(),
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        let metadata: Metadata = serde_json::from_slice(&result.stdout)
            .map_err(|e| format!("staged cargo metadata: {e}"))?;
        let compiled = metadata.compiled();
        for package in &metadata.packages {
            if !compiled.contains(package.id.as_str()) {
                continue;
            }
            if let Some(game) =
                self.shared(&package.name, &package.version, package.source.as_deref())
                && game.version != package.version
            {
                let reason = metadata
                    .conflict(package, &game.version, mods)
                    .unwrap_or_else(ids);
                return Err(format!(
                    "{reason}: {} resolved to {}, but the game locks {}",
                    package.name, package.version, game.version
                ));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    resolve: Resolve,
}
#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDep>,
}
#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    #[serde(default)]
    dep_kinds: Vec<DepKind>,
}
#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}
#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: Version,
    source: Option<String>,
    dependencies: Vec<Dependency>,
}
#[derive(Deserialize)]
struct Dependency {
    name: String,
    source: Option<String>,
    req: VersionReq,
}

impl Metadata {
    /// Only packages reachable from workspace members via normal or build dependencies are
    /// compiled for the filtered target; dev-only and disabled optional dependencies are skipped.
    fn compiled(&self) -> BTreeSet<&str> {
        let nodes: BTreeMap<&str, &Node> = self
            .resolve
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect();
        let mut visited = BTreeSet::new();
        let mut queue: std::collections::VecDeque<&str> =
            self.workspace_members.iter().map(String::as_str).collect();
        while let Some(id) = queue.pop_front() {
            if !visited.insert(id) {
                continue;
            }
            if let Some(node) = nodes.get(id) {
                for dep in &node.deps {
                    if dep.dep_kinds.is_empty()
                        || dep
                            .dep_kinds
                            .iter()
                            .any(|kind| kind.kind.as_deref() != Some("dev"))
                    {
                        queue.push_back(dep.pkg.as_str());
                    }
                }
            }
        }
        visited
    }

    fn parents<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a String> {
        self.resolve.nodes.iter().filter_map(move |node| {
            node.deps
                .iter()
                .any(|dep| dep.pkg == id)
                .then_some(&node.id)
        })
    }

    /// Start at the excluding requirement, not just any mod reaching the affected crate. For a
    /// transitive requirement walk back to its nearest mod instead of blaming the group root.
    fn conflict(
        &self,
        selected: &Package,
        game: &Version,
        mods: &[(&str, &str)],
    ) -> Option<String> {
        for parent in self.parents(&selected.id) {
            let package = self.packages.iter().find(|p| p.id == *parent)?;
            let Some(dep) = package.dependencies.iter().find(|dep| {
                dep.name == selected.name
                    && dep.source == selected.source
                    && dep.req.matches(&selected.version)
                    && !dep.req.matches(game)
            }) else {
                continue;
            };
            let mut queue = std::collections::VecDeque::from([parent]);
            let mut seen = BTreeSet::new();
            while let Some(id) = queue.pop_front() {
                if !seen.insert(id) {
                    continue;
                }
                let owner = self.packages.iter().find(|p| p.id == *id)?;
                if let Some((_, mod_id)) = mods.iter().find(|(name, _)| *name == owner.name) {
                    return Some(format!(
                        "{mod_id}: {} requires {} {}",
                        package.name, dep.name, dep.req
                    ));
                }
                queue.extend(self.parents(id));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn the_excluding_transitive_requirement_is_attributed_to_its_group_member() {
        let temp = tempfile::tempdir().unwrap();
        let stage = temp.path();
        let write = |path: &str, body: &str| {
            let path = stage.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nmembers=['a','b']\nresolver='3'\n",
        );
        write(
            ".cargo/config.toml",
            "[source.crates-io]\nreplace-with='local'\n[source.local]\ndirectory='vendor'\n",
        );
        let checksum = "a".repeat(64);
        for (dir, name, version, deps) in [
            ("a", "first", "1.0.0", "shared='1'"),
            ("b", "second", "1.0.0", "helper={path='../helper'}"),
            (
                "helper",
                "helper",
                "1.0.0",
                "alias={package='shared',version='=1.1.0'}",
            ),
            ("vendor/old", "shared", "1.0.0", ""),
            ("vendor/new", "shared", "1.1.0", ""),
        ] {
            write(
                &format!("{dir}/Cargo.toml"),
                &format!("[package]\nname='{name}'\nversion='{version}'\n[dependencies]\n{deps}\n"),
            );
            write(&format!("{dir}/src/lib.rs"), "pub struct Test;");
            if name == "shared" {
                write(
                    &format!("{dir}/.cargo-checksum.json"),
                    &format!(r#"{{"package":"{checksum}","files":{{}}}}"#),
                );
            }
        }
        let pins = GamePins::parse(&format!("version=4\n[[package]]\nname='shared'\nversion='1.0.0'\nsource='{CRATES_IO}'\nchecksum='{checksum}'\n")).unwrap();
        write(
            "Cargo.lock",
            &pins.seed(&stage.join("a/Cargo.lock")).unwrap(),
        );
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["metadata", "--offline"])
            .current_dir(stage)
            .env("CARGO_HOME", stage.join("cargo-home"))
            .env("CARGO_ENCODED_RUSTFLAGS", "");
        let error = pins
            .resolve(
                cargo,
                "wasm32-unknown-unknown",
                &[("first", "innocent"), ("second", "addon")],
            )
            .unwrap_err();
        for word in ["addon", "helper", "shared", "=1.1.0", "1.0.0"] {
            assert!(error.contains(word), "{error}");
        }
        assert!(!error.contains("innocent"), "{error}");
    }

    #[test]
    #[ignore = "daily"]
    fn resolve_ignores_non_target_dev_and_disabled_optional_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        let stage = temp.path();
        let write = |path: &str, body: &str| {
            let path = stage.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nmembers=['member']\nresolver='3'\n",
        );
        write(
            ".cargo/config.toml",
            "[source.crates-io]\nreplace-with='local'\n[source.local]\ndirectory='vendor'\n",
        );
        let checksum = "a".repeat(64);
        write(
            "member/Cargo.toml",
            concat!(
                "[package]\nname='member'\nversion='1.0.0'\n",
                "[dependencies]\nhelper={path='../helper'}\nshared={version='=1.1.0',optional=true}\n",
                "[dev-dependencies]\nshared='=1.1.0'\n",
            ),
        );
        write("member/src/lib.rs", "pub struct Test;");
        write(
            "helper/Cargo.toml",
            concat!(
                "[package]\nname='helper'\nversion='1.0.0'\n",
                "[target.'cfg(windows)'.dependencies]\nshared='=1.1.0'\n",
            ),
        );
        write("helper/src/lib.rs", "pub struct Helper;");
        for (dir, version) in [("vendor/old", "1.0.0"), ("vendor/new", "1.1.0")] {
            write(
                &format!("{dir}/Cargo.toml"),
                &format!("[package]\nname='shared'\nversion='{version}'\n"),
            );
            write(&format!("{dir}/src/lib.rs"), "pub struct Shared;");
            write(
                &format!("{dir}/.cargo-checksum.json"),
                &format!(r#"{{"package":"{checksum}","files":{{}}}}"#),
            );
        }
        let pins = GamePins::parse(&format!(
            "version=4\n[[package]]\nname='shared'\nversion='1.0.0'\nsource='{CRATES_IO}'\nchecksum='{checksum}'\n"
        ))
        .unwrap();
        write(
            "Cargo.lock",
            &pins.seed(&stage.join("member/Cargo.lock")).unwrap(),
        );
        let cargo_cmd = || {
            let mut cargo = Command::new(env!("CARGO"));
            cargo
                .args(["metadata", "--offline"])
                .current_dir(stage)
                .env("CARGO_HOME", stage.join("cargo-home"))
                .env("CARGO_ENCODED_RUSTFLAGS", "");
            cargo
        };

        // None of cfg(windows), dev-dependencies, or disabled optional dependencies are compiled
        // for wasm32-unknown-unknown, so resolving for wasm must succeed.
        pins.resolve(
            cargo_cmd(),
            "wasm32-unknown-unknown",
            &[("member", "my_mod")],
        )
        .unwrap();

        // Enabling the optional dependency compiles shared 1.1.0 for wasm and must be refused.
        let mut with_opt = cargo_cmd();
        with_opt.args(["--features", "member/shared"]);
        let error = pins
            .resolve(with_opt, "wasm32-unknown-unknown", &[("member", "my_mod")])
            .unwrap_err();
        for word in ["my_mod", "shared", "=1.1.0", "1.0.0"] {
            assert!(error.contains(word), "{error}");
        }

        // Targeting Windows compiles helper's cfg(windows) dependency and must be refused.
        let error = pins
            .resolve(
                cargo_cmd(),
                "x86_64-pc-windows-msvc",
                &[("member", "my_mod")],
            )
            .unwrap_err();
        for word in ["my_mod", "shared", "=1.1.0", "1.0.0"] {
            assert!(error.contains(word), "{error}");
        }
    }
}
