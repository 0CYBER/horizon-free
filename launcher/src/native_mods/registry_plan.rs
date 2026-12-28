//! One dependency plan shared by source staging and immutable prebuilt SDK builds.
use super::{
    api::Project,
    crates::Wanted,
    registry_lock::{conflicts, same_crate, Identity, ModEdges, RegistryLock},
    stopped::{shown, Stopped},
};
use crate::i18n::trf;
use std::collections::BTreeSet;
use std::path::Path;

mod private;
use private::Private;

#[cfg(test)]
mod private_tests;

fn not_locked(mod_id: &str, name: &str, version: &str) -> String {
    trf(
        "{mod} is switched off here: its Cargo.lock doesn't list {crate} {version}. Its author has to renew that file.",
        &[
            ("mod", mod_id),
            ("crate", &shown(name)),
            ("version", &shown(version)),
        ],
    )
}

fn needs_newer(mod_id: &str, name: &str, game: &semver::Version) -> String {
    trf(
        "{mod} is switched off here: it needs a newer version of {crate} than {version}, the one this game has. Its author has to allow that one, or Horizon has to update it.",
        &[
            ("mod", mod_id),
            ("crate", name),
            ("version", &game.to_string()),
        ],
    )
}

fn needs_older(mod_id: &str, kept: &Identity) -> String {
    trf(
        "{mod} is switched off here: it only takes {crate} {version}, which doesn't go together with the newer one this game has. Its author has to allow that one.",
        &[
            ("mod", mod_id),
            ("crate", &kept.name),
            ("version", &kept.version.to_string()),
        ],
    )
}

/// A mod with crates of its own.
struct Owned {
    id: String,
    /// Its crate.
    root: String,
    pins: RegistryLock,
    /// The game's crates it locked at another version.
    taken: BTreeSet<Identity>,
}

pub(super) struct Plan {
    pub game: RegistryLock,
    pub mods: RegistryLock,
    pub allowed: RegistryLock,
    owned: Vec<Owned>,
    private: Private,
    patches: BTreeSet<String>,
    /// The crates a mod only takes at an older version than the game's.
    kept: BTreeSet<Identity>,
    roots: BTreeSet<String>,
    /// Mods taking the game's versions in place of their own. Private workspace
    /// substitutions are diagnostic only and never authorize omitting a mod.
    pub moved: BTreeSet<String>,
    /// Which crates those take at the game's version, in the words of the build log.
    pub notes: Vec<String>,
}

/// What [`Plan::take_from_game`] changed, as the [`Plan`] keeps it.
struct Taken {
    kept: BTreeSet<Identity>,
    moved: BTreeSet<String>,
    notes: Vec<String>,
}

/// Whether `pins` hold a version of the crate a mod asks for that meets its requirement.
fn locks(pins: &RegistryLock, request: &Wanted) -> bool {
    pins.packages.keys().any(|id| meets(id, request))
}

fn meets(id: &Identity, request: &Wanted) -> bool {
    id.name == request.name && request.requirement.matches(&id.version)
}

/// The versions of the crates that a mod asks for in its own Cargo.toml files, as `pins` hold them.
fn asked_for(pins: &RegistryLock, asked: &[&Wanted]) -> Vec<Identity> {
    let asked = |id: &&Identity| asked.iter().any(|request| meets(id, request));
    pins.packages.keys().filter(asked).cloned().collect()
}

/// Notes in `kept` the crates that the mod asking for `asked` only takes at an older version than
/// the game's. Refuses it when it needs a newer one.
fn keep_older(
    game: &RegistryLock,
    owned: &Owned,
    asked: &[&Wanted],
    kept: &mut BTreeSet<Identity>,
) -> Result<(), Stopped> {
    // What the mod itself asks for decides whether it can take the game's version.
    for request in asked {
        let held = owned.pins.packages.keys().find(|id| meets(id, request));
        let held = held.ok_or("a crate the mod locked is gone")?;
        let mut games = game.packages.keys();
        let own = games.find(|own| same_crate(own, held) && !meets(own, request));
        match own {
            Some(own) if held.version < own.version => {
                kept.insert(held.clone());
            }
            Some(own) => {
                let why = needs_newer(&owned.id, &own.name, &own.version);
                return Err(Stopped::because(&owned.id, why));
            }
            None => {}
        }
    }
    Ok(())
}

impl Plan {
    pub fn read(game: &str, projects: &[Project<'_>], wanted: &[Wanted]) -> Result<Self, Stopped> {
        let game = RegistryLock::parse(game)?;
        let mut owned: Vec<Owned> = Vec::new();
        let mut asked: Vec<Vec<&Wanted>> = Vec::new();
        let roots = projects
            .iter()
            .map(|project| project.package.clone())
            .collect();
        for project in projects {
            let bundle = project.bundle;
            let id = &bundle.manifest.id;
            let requested: Vec<_> = wanted.iter().filter(|w| w.mod_id == *id).collect();
            if requested.is_empty() {
                continue;
            }
            if !bundle.dir.join("Cargo.lock").is_file() {
                return Err(Stopped::because(id, trf("{mod} is switched off here: it uses other crates, but has no Cargo.lock file. Its author has to add one.", &[("mod", id)])));
            }
            let pins = RegistryLock::parse(&super::read_lock(&bundle.dir)?)
                .map_err(|why| Stopped::refused(id, why))?;
            for request in &requested {
                if !locks(&pins, request) {
                    let why = not_locked(id, &request.name, &request.version);
                    return Err(Stopped::because(id, why));
                }
            }
            asked.push(requested);
            owned.push(Owned {
                id: id.clone(),
                root: project.package.clone(),
                pins,
                taken: BTreeSet::new(),
            });
        }
        let Taken { kept, moved, notes } = Self::take_from_game(&game, &mut owned, &asked)?;
        let mut mods = RegistryLock::default();
        for owned in &owned {
            mods.extend(&owned.pins)?;
        }
        // Check every supplied checksum before choosing a single seed for each
        // private line. The originals remain the authority for Cargo's result.
        let mut allowed = game.clone();
        allowed.extend(&mods)?;
        let private = Private::read(&game, &owned, wanted)?;
        let choices = private.choices(None)?;
        private.seed(&mut mods, &choices);
        Ok(Self {
            game,
            mods,
            allowed,
            owned,
            private,
            patches: BTreeSet::new(),
            kept,
            roots,
            moved,
            notes,
        })
    }

    /// Gives the mods whose crates can't be built as they locked them ([`conflicts`]) the game's
    /// versions, and nobody else: what one takes can make another conflict, so this goes on until
    /// none does. Returns what they keep all the same, which they are and what they took.
    fn take_from_game(
        game: &RegistryLock,
        owned: &mut [Owned],
        asked: &[Vec<&Wanted>],
    ) -> Result<Taken, Stopped> {
        let locked: Vec<RegistryLock> = owned.iter().map(|owned| owned.pins.clone()).collect();
        let used = |owned: &[Owned]| -> Vec<BTreeSet<Identity>> {
            let each = owned.iter().zip(asked);
            each.map(|(owned, asked)| owned.pins.used(asked_for(&owned.pins, asked)))
                .collect()
        };
        let mut kept = BTreeSet::new();
        let mut moving: BTreeSet<usize> = BTreeSet::new();
        let mut notes = Vec::new();
        loop {
            let uses = used(owned);
            let more: Vec<usize> = (0..owned.len())
                .filter(|at| !moving.contains(at))
                .filter(|&at| conflicts(game, &owned[at].pins, &uses, at))
                .collect();
            if more.is_empty() {
                // The game's other crates came along for what its own need. One that a mod
                // uses at another version, and the mod it came to doesn't, isn't for either.
                for &at in &moving {
                    owned[at].pins.leave_out(|id| {
                        let elsewhere = |other: &Identity| other.name == id.name && other != id;
                        !uses[at].contains(id) && uses.iter().flatten().any(elsewhere)
                    });
                }
                let moved = moving.iter().map(|&at| owned[at].id.clone()).collect();
                return Ok(Taken { kept, moved, notes });
            }
            for at in more {
                keep_older(game, &owned[at], &asked[at], &mut kept)?;
                moving.insert(at);
            }
            notes.clear();
            for &at in &moving {
                let owned = &mut owned[at];
                owned.pins = locked[at].clone();
                let moved = owned.pins.take_from_game(game, &kept);
                owned.taken = moved.values().cloned().collect();
                notes.extend(moved.iter().map(|(old, new)| {
                    format!(
                        "{}: {} {}, the game's, instead of {} from the mod's Cargo.lock",
                        owned.id, new.name, new.version, old.version
                    )
                }));
            }
        }
    }

    /// Patches come only from the validated SDK identity, never from a mod manifest.
    pub fn authorize_game_patches(&mut self, patches: &toml::Table) {
        let names = patches
            .values()
            .flat_map(|registry| {
                registry
                    .as_table()
                    .expect("validated SDK patch registry")
                    .keys()
                    .cloned()
            })
            .collect();
        self.allowed.allow_game_patch_edges(&self.game, &names);
        self.patches = names;
    }

    /// Check the game, each mod's own pins, and the graphs below shared private
    /// packages against the installed mods that supplied those exact versions.
    pub fn check(&self, resolved: &RegistryLock) -> Result<(), Stopped> {
        self.check_pins(resolved)
            .map_err(|error| self.misfit(resolved).unwrap_or(error))
    }

    fn check_pins(&self, resolved: &RegistryLock) -> Result<(), Stopped> {
        let mut extra = ModEdges::new();
        let mut supplied = ModEdges::new();
        let choices = self.private.choices(Some(resolved))?;
        for owner in &self.owned {
            let Owned {
                id,
                root,
                pins,
                taken,
            } = owner;
            let shared = self
                .private
                .witnesses(owner, resolved, &choices, &mut supplied)?;
            let mut skip_local: BTreeSet<String> = self
                .roots
                .iter()
                .filter(|other| *other != root)
                .cloned()
                .collect();
            skip_local.extend(
                super::api::PACKAGES
                    .iter()
                    .map(|(package, _)| (*package).to_owned()),
            );
            skip_local.insert(super::internals::package(id));
            // Only the subgraph below a proven hand-off may come from another
            // mod. Its exact checksums and edges are checked below, before fetch.
            resolved.check_mod(
                id,
                root,
                &skip_local,
                &[&self.game, pins],
                &resolved.used(shared),
            )?;
            // What this can't follow is the mod's own lock.
            resolved
                .mod_edges(id, root, &skip_local, pins, &self.game, taken, &mut extra)
                .map_err(|why| Stopped::refused(id, why))?;
        }
        if choices.is_empty() {
            return Ok(self
                .allowed
                .check_partial_resolution_with(resolved, &self.game, &extra)?);
        }
        let mut fits = self.allowed.clone();
        fits.select_private(&choices);
        for id in resolved.used(choices.values().cloned()) {
            if self.game.packages.contains_key(&id) {
                continue;
            }
            let missing = || {
                trf(
                    "No installed mod supplies the locked dependencies of {crate} {version}.",
                    &[("crate", &id.name), ("version", &id.version.to_string())],
                )
            };
            let mut edges = supplied.remove(&id).ok_or_else(missing)?;
            let pin = fits.packages.get_mut(&id).ok_or_else(missing)?;
            // Only an SDK substitution below can introduce a local edge.
            edges.retain(|edge| !edge.source.is_empty());
            pin.edges = edges;
        }
        // The supplier's evidence is its original registry lock. Apply the
        // SDK's exact source substitutions only after collecting those edges.
        if !self.patches.is_empty() {
            fits.allow_game_patch_edges(&self.game, &self.patches);
        }
        for edges in extra.values_mut() {
            *edges = edges
                .iter()
                .map(|edge| choices.get(edge).unwrap_or(edge).clone())
                .collect();
        }
        Ok(fits.check_partial_resolution_with(resolved, &self.game, &extra)?)
    }

    /// Why a mod doesn't go together with the game's crates, when it is about their versions: it
    /// only takes an older one, or one of its crates made Cargo look for a newer one. Of several
    /// mods, this doesn't say which.
    fn misfit(&self, resolved: &RegistryLock) -> Option<Stopped> {
        let [Owned { id, taken, .. }] = &self.owned[..] else {
            return None;
        };
        let newer = resolved.packages.keys().find_map(|found| {
            let mut games = self.game.packages.keys();
            let own = games.find(|own| taken.contains(own) && same_crate(own, found))?;
            let new = own.version < found.version && !self.allowed.packages.contains_key(found);
            new.then(|| needs_newer(id, &own.name, &own.version))
        });
        let older = || Some(needs_older(id, self.kept.first()?));
        Some(Stopped::because(id, newer.or_else(older)?))
    }

    /// Record the actual versions Cargo took, not earlier candidate seeds.
    pub(super) fn private_changes(&self, resolved: &RegistryLock) -> Result<Vec<String>, String> {
        self.private.changes(&self.owned, resolved)
    }

    pub fn explain_resolution(&self, error: String) -> String {
        let mut details = Vec::new();
        for id in self
            .mods
            .packages
            .keys()
            .filter(|id| error.contains(&id.name))
        {
            let versions = self
                .game
                .packages
                .keys()
                .filter(|game| game.name == id.name && game.version != id.version)
                .map(|game| game.version.to_string())
                .collect::<Vec<_>>();
            if !versions.is_empty() {
                details.push(format!(
                    "{}: game locks [{}], mod locks {}; the game graph must not move",
                    id.name,
                    versions.join(", "),
                    id.version
                ));
            }
        }
        if details.is_empty() {
            error
        } else {
            format!("{error}\n\n{}", details.join("\n"))
        }
    }

    pub fn fetch_with_patches(
        &self,
        rust: &crate::rust_toolchain::Toolchain,
        directory: &Path,
        patches: &toml::Table,
        verbose: bool,
    ) -> Result<(), Stopped> {
        // Resolve the validated mod workspace with its actual aliases, features
        // and defaults, rather than reconstructing package-only fetch roots.
        apply_patches(directory, patches)?;
        self.resolve_and_fetch(
            directory,
            |subcommand| super::cargo(rust, directory, subcommand),
            verbose,
        )
    }

    fn resolve_and_fetch(
        &self,
        directory: &Path,
        mut cargo: impl FnMut(&str) -> std::process::Command,
        verbose: bool,
    ) -> Result<(), Stopped> {
        let mut choices = self.private.choices(None)?;
        loop {
            let mut index = cargo("update");
            index.arg("--workspace");
            match super::run_verbose(index, super::culprit::RESOLVING, verbose, |_| {}) {
                Ok(()) => break,
                Err(error) if self.private.lower(&error, &mut choices) => {
                    let mut seed = RegistryLock::default();
                    for owner in &self.owned {
                        seed.extend(&owner.pins)?;
                    }
                    self.private.seed(&mut seed, &choices);
                    std::fs::write(
                        directory.join("Cargo.lock"),
                        seed.seed("version=4\npackage=[]\n")?,
                    )
                    .map_err(|error| error.to_string())?;
                }
                Err(error) => return Err(self.explain_resolution(error).into()),
            }
        }
        let pins = RegistryLock::parse(&super::read_lock(directory)?)?;
        self.check(&pins)?;
        let mut fetch = cargo("fetch");
        fetch.arg("--locked");
        Ok(super::run_verbose(
            fetch,
            super::culprit::DOWNLOADING,
            verbose,
            |_| {},
        )?)
    }
}

/// Only the SDK identity supplies patches; mod manifests cannot inject overrides.
pub(super) fn apply_patches(directory: &Path, patches: &toml::Table) -> Result<(), String> {
    let path = directory.join("Cargo.toml");
    let mut manifest: toml::Table = std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())?
        .parse()
        .map_err(|e| format!("Cargo.toml: {e}"))?;
    manifest.insert("patch".into(), patches.clone().into());
    std::fs::write(path, manifest.to_string()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lock records `(name, version, checksum digit, edges)`; `' '` makes a local package.
    pub(super) fn lock(packages: &[(&str, &str, char, &str)]) -> RegistryLock {
        let mut text = String::from("version=4\n");
        for (name, version, checksum, edges) in packages {
            text.push_str(&format!(
                "[[package]]\nname='{name}'\nversion='{version}'\ndependencies=[{edges}]\n"
            ));
            if *checksum != ' ' {
                text.push_str(&format!(
                    "source='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\n",
                    checksum.to_string().repeat(64)
                ));
            }
        }
        RegistryLock::parse(&text).unwrap()
    }

    /// A plan for staged mods whose root crate is named after the mod.
    fn plan(game: &RegistryLock, mods: &[(&str, RegistryLock)]) -> Plan {
        let mut all = RegistryLock::default();
        for (_, pins) in mods {
            all.extend(pins).unwrap();
        }
        let mut allowed = game.clone();
        allowed.extend(&all).unwrap();
        Plan {
            game: game.clone(),
            mods: all,
            allowed,
            private: Private::default(),
            patches: BTreeSet::new(),
            owned: mods
                .iter()
                .map(|(id, pins)| Owned {
                    id: id.to_string(),
                    root: id.to_string(),
                    pins: pins.clone(),
                    taken: BTreeSet::new(),
                })
                .collect(),
            roots: mods.iter().map(|(id, _)| id.to_string()).collect(),
            kept: Default::default(),
            moved: Default::default(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn a_mod_may_enable_features_of_a_crate_the_game_also_locks() {
        // The game locks `parent` with one optional dependency; the mod's own lock records
        // `parent` with another, which its features turn on.
        let game = lock(&[
            ("parent", "1.0.0", 'a', "'game-only'"),
            ("game-only", "1.0.0", 'b', ""),
            ("elsewhere", "1.0.0", 'c', ""),
        ]);
        let pins = lock(&[
            ("mod_a", "0.0.0", ' ', "'parent'"),
            ("parent", "1.0.0", 'a', "'mod-only'"),
            ("mod-only", "1.0.0", 'f', ""),
        ]);
        let with_lock = plan(&game, &[("mod_a", pins)]);
        let resolved = |parent: &str, extra: &[(&str, &str, char, &str)]| {
            let mut packages = vec![
                ("mod_a", "0.0.0", ' ', "'parent'"),
                ("parent", "1.0.0", 'a', parent),
                ("mod-only", "1.0.0", 'f', ""),
            ];
            packages.extend_from_slice(extra);
            lock(&packages)
        };
        with_lock.check(&resolved("'mod-only'", &[])).unwrap();
        let both = resolved(
            "'game-only', 'mod-only'",
            &[("game-only", "1.0.0", 'b', "")],
        );
        with_lock.check(&both).unwrap();
        // Without the mod's lock recording the edge, the same graph is refused.
        let without = plan(
            &game,
            &[(
                "mod_a",
                lock(&[
                    ("mod_a", "0.0.0", ' ', "'parent'"),
                    ("parent", "1.0.0", 'a', ""),
                    ("mod-only", "1.0.0", 'f', ""),
                ]),
            )],
        );
        let error = without.check(&resolved("'mod-only'", &[])).unwrap_err();
        assert!(error.contains("parent"), "{error}");
        // An edge no lock records, even to a package the game pins.
        let error = with_lock
            .check(&resolved(
                "'mod-only', 'elsewhere'",
                &[("elsewhere", "1.0.0", 'c', "")],
            ))
            .unwrap_err();
        assert!(error.contains("parent"), "{error}");
        // The game's package at another version, or with another checksum.
        for (version, checksum) in [("1.0.1", 'a'), ("1.0.0", '9')] {
            let moved = lock(&[
                ("mod_a", "0.0.0", ' ', "'parent'"),
                ("parent", version, checksum, ""),
            ]);
            let error = with_lock.check(&moved).unwrap_err();
            assert!(error.contains("parent"), "{error}");
        }
    }

    #[test]
    fn a_mod_lock_cannot_move_a_dependency_the_game_resolved() {
        let game = lock(&[
            ("parent", "1.0.0", 'a', "'child'"),
            ("child", "1.0.0", 'b', ""),
        ]);
        let pins = lock(&[
            ("mod_a", "0.0.0", ' ', "'parent'"),
            ("parent", "1.0.0", 'a', "'child'"),
            ("child", "1.1.0", 'c', ""),
        ]);
        let resolved = lock(&[
            ("mod_a", "0.0.0", ' ', "'parent'"),
            ("parent", "1.0.0", 'a', "'child'"),
            ("child", "1.1.0", 'c', ""),
        ]);
        let error = plan(&game, &[("mod_a", pins)])
            .check(&resolved)
            .unwrap_err();
        assert!(error.contains("parent"), "{error}");
    }

    #[test]
    fn a_mod_lock_cannot_add_an_edge_onto_an_sdk_patched_crate() {
        let game = lock(&[("parent", "1.0.0", 'a', ""), ("naga", "30.0.1", ' ', "")]);
        let pins = lock(&[
            ("mod_a", "0.0.0", ' ', "'parent'"),
            ("parent", "1.0.0", 'a', "'naga'"),
            ("naga", "30.0.1", ' ', ""),
        ]);
        let resolved = lock(&[
            ("mod_a", "0.0.0", ' ', "'parent'"),
            ("parent", "1.0.0", 'a', "'naga'"),
            ("naga", "30.0.1", ' ', ""),
        ]);
        let error = plan(&game, &[("mod_a", pins)])
            .check(&resolved)
            .unwrap_err();
        assert!(error.contains("parent"), "{error}");
        // The shape the lock generator writes: crates.io `naga`, which the staged resolution
        // replaces with the SDK's patched copy. The recorded edge is not the resolved one.
        let pins = lock(&[
            ("mod_a", "0.0.0", ' ', "'parent'"),
            ("parent", "1.0.0", 'a', "'naga'"),
            ("naga", "30.0.1", 'e', ""),
        ]);
        let error = plan(&game, &[("mod_a", pins)])
            .check(&resolved)
            .unwrap_err();
        assert!(error.contains("parent"), "{error}");
    }

    #[test]
    fn a_mods_lock_counts_only_for_packages_its_own_crate_reaches() {
        let game = lock(&[("parent", "1.0.0", 'a', ""), ("child", "1.0.0", 'b', "")]);
        let mods = [
            (
                "mod_a",
                lock(&[
                    ("mod_a", "0.0.0", ' ', "'parent'"),
                    ("parent", "1.0.0", 'a', ""),
                ]),
            ),
            (
                "mod_b",
                lock(&[
                    ("mod_b", "0.0.0", ' ', "'parent'"),
                    ("parent", "1.0.0", 'a', "'child'"),
                    ("child", "1.0.0", 'b', ""),
                ]),
            ),
        ];
        let resolved = |b: &str| {
            lock(&[
                ("mod_a", "0.0.0", ' ', "'parent'"),
                ("mod_b", "0.0.0", ' ', b),
                ("parent", "1.0.0", 'a', "'child'"),
                ("child", "1.0.0", 'b', ""),
            ])
        };
        // mod_b's record of `parent` counts only when mod_b's own crate reaches `parent`.
        let error = plan(&game, &mods).check(&resolved("")).unwrap_err();
        assert!(error.contains("parent"), "{error}");
        plan(&game, &mods).check(&resolved("'parent'")).unwrap();
    }

    /// Both mods reach `parent` through `gate` in the shared workspace, but only mod_a turns on
    /// `gate`'s dependency on it, and mod_a's lock leaves out `parent -> child`. mod_b's lock
    /// lists that edge on a `parent` record nothing in its own lock leads to.
    #[test]
    fn an_orphan_record_in_one_mods_lock_authorises_nothing() {
        let game = lock(&[
            ("gate", "1.0.0", 'a', "'parent'"),
            ("parent", "1.0.0", 'b', ""),
            ("child", "1.0.0", 'c', ""),
        ]);
        let mods = [
            (
                "mod_a",
                lock(&[
                    ("mod_a", "0.0.0", ' ', "'gate'"),
                    ("gate", "1.0.0", 'a', "'parent'"),
                    ("parent", "1.0.0", 'b', ""),
                ]),
            ),
            (
                "mod_b",
                lock(&[
                    ("mod_b", "0.0.0", ' ', "'gate'"),
                    ("gate", "1.0.0", 'a', ""),
                    ("parent", "1.0.0", 'b', "'child'"),
                    ("child", "1.0.0", 'c', ""),
                ]),
            ),
        ];
        let resolved = lock(&[
            ("mod_a", "0.0.0", ' ', "'gate'"),
            ("mod_b", "0.0.0", ' ', "'gate'"),
            ("gate", "1.0.0", 'a', "'parent'"),
            ("parent", "1.0.0", 'b', "'child'"),
            ("child", "1.0.0", 'c', ""),
        ]);
        let error = plan(&game, &mods).check(&resolved).unwrap_err();
        assert!(error.contains("parent"), "{error}");
    }
    #[test]
    fn sdk_partial_graph_accepts_inactive_edges_but_refuses_new_registry_edges() {
        let original = format!(
            "version=4\n[[package]]\nname='game'\nversion='1.0.0'\ndependencies=['log']\n[[package]]\nname='log'\nversion='0.4.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\n",
            "a".repeat(64)
        );
        let plan = Plan::read(&original, &[], &[]).unwrap();
        let narrower = original.replace("dependencies=['log']", "dependencies=[]");
        plan.allowed
            .check_partial_resolution(&RegistryLock::parse(&narrower).unwrap(), &plan.game)
            .unwrap();
        let added = format!("{original}dependencies=['game']\n");
        assert!(plan
            .allowed
            .check_partial_resolution(&RegistryLock::parse(&added).unwrap(), &plan.game)
            .is_err());
    }

    #[test]
    fn production_plan_preserves_isolated_game_patch_identity() {
        let original = "version=4\n[[package]]\nname='allocator-sys'\nversion='0.1.49'\n";
        let plan = Plan::read(original, &[], &[]).unwrap();
        plan.allowed
            .check_resolution(
                &RegistryLock::parse(original).unwrap(),
                &RegistryLock::default(),
            )
            .unwrap();
        let moved = RegistryLock::parse(&original.replace("0.1.49", "0.1.50")).unwrap();
        // Both fetch and SDK compilation use allowed against resolved, with an empty game argument.
        let error = plan
            .allowed
            .check_resolution(&moved, &RegistryLock::default())
            .unwrap_err();
        assert!(error.contains("allocator-sys"), "{error}");
    }

    #[test]
    fn cargo_resolves_registry_parent_through_sdk_local_patch_without_compiling() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "vendor/allocator/src",
            "sdk/allocator-sys/src",
            "src",
            ".cargo",
        ] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for (path, text) in [
            (
                "Cargo.toml",
                "[package]\nname='fixture'\nversion='1.0.0'\n[workspace]\n[dependencies]\nallocator='1'\n",
            ),
            ("src/lib.rs", ""),
            (
                "vendor/allocator/Cargo.toml",
                "[package]\nname='allocator'\nversion='1.0.0'\n[dependencies]\nallocator-sys='0.1'\n",
            ),
            ("vendor/allocator/src/lib.rs", ""),
            (
                "sdk/allocator-sys/Cargo.toml",
                "[package]\nname='allocator-sys'\nversion='0.1.49'\n",
            ),
            ("sdk/allocator-sys/src/lib.rs", ""),
            (
                ".cargo/config.toml",
                "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory='vendor'\n",
            ),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        std::fs::write(
            root.join("vendor/allocator/.cargo-checksum.json"),
            format!(r#"{{"package":"{}","files":{{}}}}"#, "a".repeat(64)),
        )
        .unwrap();
        let patches: toml::Table = format!(
            "[crates-io]\nallocator-sys={{path={:?}}}\n",
            root.join("sdk/allocator-sys").to_string_lossy()
        )
        .parse()
        .unwrap();
        apply_patches(root, &patches).unwrap();
        let output = std::process::Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let game = format!(
            "version=4\n[[package]]\nname='allocator'\nversion='1.0.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\ndependencies=['allocator-sys']\n[[package]]\nname='allocator-sys'\nversion='0.1.49'\n",
            "a".repeat(64)
        );
        RegistryLock::parse(&game)
            .unwrap()
            .check_resolution(
                &RegistryLock::parse(&text).unwrap(),
                &RegistryLock::default(),
            )
            .unwrap();
        assert!(!root.join("target").exists());
    }

    #[test]
    fn mod_only_registry_edge_can_use_the_same_version_sdk_naga_patch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in ["vendor/mod-parent/src", "sdk/naga/src", "src", ".cargo"] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for (path, text) in [
            (
                "Cargo.toml",
                "[package]\nname='fixture'\nversion='1.0.0'\n[workspace]\n[dependencies]\nmod-parent='1'\n",
            ),
            ("src/lib.rs", ""),
            (
                "vendor/mod-parent/Cargo.toml",
                "[package]\nname='mod-parent'\nversion='1.0.0'\n[dependencies]\nnaga='30'\n",
            ),
            ("vendor/mod-parent/src/lib.rs", ""),
            (
                "sdk/naga/Cargo.toml",
                "[package]\nname='naga'\nversion='30.0.1'\n",
            ),
            ("sdk/naga/src/lib.rs", ""),
            (
                ".cargo/config.toml",
                "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory='vendor'\n",
            ),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        std::fs::write(
            root.join("vendor/mod-parent/.cargo-checksum.json"),
            format!(r#"{{"package":"{}","files":{{}}}}"#, "a".repeat(64)),
        )
        .unwrap();
        let patches: toml::Table = format!(
            "[crates-io]\nnaga={{path={:?}}}\n",
            root.join("sdk/naga").to_string_lossy()
        )
        .parse()
        .unwrap();
        // First obtain the mod's independent registry lock, without SDK patches.
        std::fs::create_dir_all(root.join("vendor/naga/src")).unwrap();
        std::fs::write(
            root.join("vendor/naga/Cargo.toml"),
            "[package]\nname='naga'\nversion='30.0.1'\n",
        )
        .unwrap();
        std::fs::write(root.join("vendor/naga/src/lib.rs"), "").unwrap();
        std::fs::write(
            root.join("vendor/naga/.cargo-checksum.json"),
            format!(r#"{{"package":"{}","files":{{}}}}"#, "b".repeat(64)),
        )
        .unwrap();
        let original = std::process::Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            original.status.success(),
            "{}",
            String::from_utf8_lossy(&original.stderr)
        );
        let mod_lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let pins = RegistryLock::parse(&mod_lock).unwrap();
        apply_patches(root, &patches).unwrap();
        let output = std::process::Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let resolved = RegistryLock::parse(&text).unwrap();
        let game_lock = "version=4\n[[package]]\nname='naga'\nversion='30.0.1'\n";
        let mut plan = Plan::read(game_lock, &[], &[]).unwrap();
        plan.allowed.extend(&pins).unwrap();
        let before = plan
            .allowed
            .check_resolution(&resolved, &RegistryLock::default())
            .unwrap_err();
        assert!(before.contains("mod-parent"), "{before}");
        plan.authorize_game_patches(&patches);
        plan.allowed
            .check_resolution(&resolved, &RegistryLock::default())
            .unwrap();
        // Authorization is directional and version-exact: neither re-sourcing the
        // SDK package nor actually moving its version is permission to change it.
        for bad in [&mod_lock, &text.replace("30.0.1", "30.0.2")] {
            assert!(plan
                .allowed
                .check_resolution(&RegistryLock::parse(bad).unwrap(), &RegistryLock::default())
                .is_err());
        }
        // A game-owned parent's original edges remain strict, too.
        let mut game_parent = Plan::read(&text, &[], &[]).unwrap();
        game_parent.allowed.extend(&pins).unwrap();
        game_parent.authorize_game_patches(&patches);
        assert!(game_parent
            .allowed
            .check_resolution(&pins, &RegistryLock::default())
            .is_err());
        println!(
            "ORIGINAL MOD LOCK:\n{mod_lock}\nSDK PATCHED RESOLUTION:\n{text}\nOLD CHECK REFUSAL: {before}\nAUTHORIZED CHECK: accepted"
        );
        assert!(!root.join("target").exists());
    }

    #[test]
    fn cargo_optional_game_edges_may_shrink_but_not_grow_or_move() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["bumpalo", "allocator-api2", "unexpected"] {
            let crate_dir = root.join("vendor").join(name);
            std::fs::create_dir_all(crate_dir.join("src")).unwrap();
            let extra = if name == "bumpalo" {
                "[dependencies]\nallocator-api2={version='1',optional=true}\nunexpected={version='1',optional=true}\n"
            } else {
                ""
            };
            std::fs::write(
                crate_dir.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='1.0.0'\n{extra}"),
            )
            .unwrap();
            std::fs::write(crate_dir.join("src/lib.rs"), "").unwrap();
            std::fs::write(
                crate_dir.join(".cargo-checksum.json"),
                format!(r#"{{"package":"{}","files":{{}}}}"#, "a".repeat(64)),
            )
            .unwrap();
        }
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        std::fs::write(
            root.join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory='vendor'\n",
        )
        .unwrap();
        let resolve = |features: &str| {
            std::fs::write(root.join("Cargo.toml"), format!("[package]\nname='fixture'\nversion='1.0.0'\n[workspace]\n[dependencies]\nbumpalo={{version='1',default-features=false,features=[{features}]}}\n")).unwrap();
            let output = std::process::Command::new("cargo")
                .args(["generate-lockfile", "--offline"])
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            std::fs::read_to_string(root.join("Cargo.lock")).unwrap()
        };
        let game = resolve("'allocator-api2'");
        let plan = Plan::read(&game, &[], &[]).unwrap();
        let narrower = resolve("");
        let narrower = RegistryLock::parse(&narrower).unwrap();
        plan.allowed
            .check_partial_resolution(&narrower, &plan.game)
            .unwrap();
        // A mod's own graph may shrink too, when only its tests turn a feature on, never grow.
        plan.allowed
            .check_partial_resolution(&narrower, &RegistryLock::default())
            .unwrap();
        let added = resolve("'unexpected'");
        assert!(plan
            .allowed
            .check_partial_resolution(
                &RegistryLock::parse(&added).unwrap(),
                &RegistryLock::default()
            )
            .unwrap_err()
            .contains("bumpalo"));
        assert!(plan
            .allowed
            .check_partial_resolution(&RegistryLock::parse(&added).unwrap(), &plan.game)
            .unwrap_err()
            .contains("bumpalo"));
        // A mod whose own lock records that feature compiles its own bumpalo with it.
        let added = RegistryLock::parse(&added).unwrap();
        let mut with_mod = Plan::read(&game, &[], &[]).unwrap();
        with_mod.allowed.extend(&added).unwrap();
        with_mod.owned.push(Owned {
            id: "example".into(),
            root: "fixture".into(),
            pins: added.clone(),
            taken: BTreeSet::new(),
        });
        with_mod.check(&added).unwrap();
        let moved = game.replace(
            "name = \"bumpalo\"\nversion = \"1.0.0\"",
            "name = \"bumpalo\"\nversion = \"1.0.1\"",
        );
        assert_ne!(moved, game);
        assert!(plan
            .allowed
            .check_partial_resolution(&RegistryLock::parse(&moved).unwrap(), &plan.game)
            .unwrap_err()
            .contains("bumpalo"));
        assert!(with_mod
            .check(&RegistryLock::parse(&moved).unwrap())
            .unwrap_err()
            .contains("bumpalo"));
    }

    #[test]
    fn fetch_retains_actual_feature_closure_and_excludes_unreachable_pins() {
        const ACTOR: &str = "HORIZON_REGISTRY_FETCH_TEST_ACTOR";
        if std::env::var_os(ACTOR).is_none() {
            let home = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", "native_mods::registry_plan::tests::fetch_retains_actual_feature_closure_and_excludes_unreachable_pins", "--nocapture"])
                .env(ACTOR, "1")
                .env("HORIZON_LAUNCHER_HOME", home.path())
                .output().unwrap();
            let stdout = String::from_utf8(output.stdout).unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                stdout.contains("test result: ok. 1 passed;"),
                "exact-name child did not run one test:\n{stdout}\n{stderr}"
            );
            return;
        }
        assert!(
            !super::super::log_path().exists(),
            "the isolated actor must start with a fresh home"
        );
        // Production build entries call logged()/clear_log(); native-lock also
        // creates root() before resolution. This direct unit call bypasses them.
        super::super::clear_log().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["feature-parent", "feature-only"] {
            let folder = root.join("vendor").join(name);
            std::fs::create_dir_all(folder.join("src")).unwrap();
            let extra = if name == "feature-parent" {
                "[dependencies]\nfeature-only={version='1',optional=true}\n[features]\ndefault=['feature-only']\n"
            } else {
                ""
            };
            std::fs::write(
                folder.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='1.0.0'\n{extra}"),
            )
            .unwrap();
            std::fs::write(folder.join("src/lib.rs"), "").unwrap();
            std::fs::write(
                folder.join(".cargo-checksum.json"),
                format!(r#"{{"package":"{}","files":{{}}}}"#, "a".repeat(64)),
            )
            .unwrap();
        }
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        std::fs::write(
            root.join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory='vendor'\n",
        )
        .unwrap();
        // Alias, explicit feature and default-feature semantics are left intact.
        let manifest = "[package]\nname='fixture'\nversion='1.0.0'\n[workspace]\n[dependencies]\nalias={package='feature-parent',version='1',default-features=false,features=['feature-only']}\n";
        std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
        let cargo = |subcommand: &str| {
            let mut command = std::process::Command::new("cargo");
            command
                .arg(subcommand)
                .arg("--offline")
                .current_dir(root)
                .env("CARGO_HOME", root.join("cold-cargo-home"));
            command
        };
        let generated = cargo("generate-lockfile").output().unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let game = format!(
            "{}\n[[package]]\nname='outside-closure'\nversion='1.0.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\n",
            std::fs::read_to_string(root.join("Cargo.lock")).unwrap(),
            "b".repeat(64)
        );
        std::fs::write(root.join("Cargo.lock"), &game).unwrap();
        let plan = Plan::read(&game, &[], &[]).unwrap();
        plan.resolve_and_fetch(root, cargo, false).unwrap();
        let lock = RegistryLock::parse(&std::fs::read_to_string(root.join("Cargo.lock")).unwrap())
            .unwrap();
        assert!(lock.packages.keys().any(|id| id.name == "feature-only"));
        assert!(!lock.packages.keys().any(|id| id.name == "outside-closure"));
        // No source for outside-closure exists: eagerly fetching the union would fail.
        assert!(!root.join("vendor/outside-closure").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            manifest
        );
        let metadata = cargo("metadata")
            .args(["--locked", "--format-version", "1"])
            .output()
            .unwrap();
        assert!(
            metadata.status.success(),
            "{}",
            String::from_utf8_lossy(&metadata.stderr)
        );
        assert!(!root.join("target").exists());
    }

    /// A mod's id, what it asks for and its lock.
    pub(super) type Locked<'a> = (&'a str, &'a [(&'a str, &'a str)], String);

    /// [`Plan::read`] of real mod folders.
    pub(super) fn read(game: &str, mods: &[Locked<'_>]) -> Result<Plan, Stopped> {
        let dir = tempfile::tempdir().unwrap();
        let mut wanted = Vec::new();
        for (id, asks, lock) in mods {
            let folder = dir.path().join(id);
            super::super::tests::write_bundle(&folder, id, "");
            std::fs::write(folder.join("Cargo.toml"), format!("[package]\nname='{id}'\nversion='0.0.0'\n[dependencies]\nhorizon-mod-api={{path='.horizon/sdk/api/crates/horizon-mod-api'}}\n")).unwrap();
            std::fs::write(folder.join("Cargo.lock"), lock).unwrap();
            wanted.extend(asks.iter().map(|(name, version)| Wanted {
                mod_id: (*id).into(),
                parent: (*id).into(),
                name: (*name).into(),
                version: (*version).into(),
                requirement: semver::VersionReq::parse(version).unwrap(),
            }));
        }
        let bundles = super::super::bundles(dir.path()).unwrap();
        let projects: Vec<_> = bundles.iter().map(|b| Project::read(b).unwrap()).collect();
        Plan::read(game, &projects, &wanted)
    }

    /// The text of lock records `(name, version, checksum digit, edges)`; `' '` is a local one.
    pub(super) fn text(packages: &[(&str, &str, char, &str)]) -> String {
        let records = packages.iter().map(|(name, version, checksum, edges)| {
            let from = match checksum {
                ' ' => String::new(),
                digit => format!(
                    "source='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\n",
                    digit.to_string().repeat(64)
                ),
            };
            format!("[[package]]\nname='{name}'\nversion='{version}'\n{from}dependencies=[{edges}]\n")
        });
        format!("version=4\n{}", records.collect::<String>())
    }

    /// The game was updated since the mod was locked: both have `parent`, at the same version, and
    /// the game's is resolved with a newer `child`.
    const GAME: [(&str, &str, char, &str); 2] = [
        ("child", "1.0.5", 'c', ""),
        ("parent", "1.0.0", 'a', "'child'"),
    ];
    const LOCKED: [(&str, &str, char, &str); 4] = [
        ("child", "1.0.4", 'b', ""),
        ("mod_a", "0.0.0", ' ', "'parent', 'own'"),
        ("own", "0.3.1", 'd', "'child'"),
        ("parent", "1.0.0", 'a', "'child'"),
    ];

    #[test]
    fn a_mod_takes_the_games_compatible_version_of_a_crate_they_share_and_keeps_its_own() {
        let asks = [("parent", "1"), ("own", "0.3"), ("child", "1")];
        let plan = read(&text(&GAME), &[("mod_a", &asks, text(&LOCKED))]).unwrap();
        // What Cargo starts from, and what it may come out with.
        let seed = plan.mods.seed("version=4\npackage=[]\n").unwrap();
        let mut resolved = LOCKED;
        resolved[0] = GAME[0];
        assert_eq!(
            RegistryLock::parse(&seed)
                .unwrap()
                .packages
                .keys()
                .collect::<Vec<_>>(),
            lock(&resolved).packages.keys().collect::<Vec<_>>()
        );
        plan.check(&lock(&resolved)).unwrap();
        // The mod's own version of it, the game's from somewhere else, and another version or
        // file of the crate only the mod has.
        for (at, record) in [
            (0, LOCKED[0]),
            (0, ("child", "1.0.5", 'e', "")),
            (0, ("child", "1.0.6", 'c', "")),
            (2, ("own", "0.3.2", 'd', "'child'")),
            (2, ("own", "0.3.1", 'e', "'child'")),
        ] {
            let mut moved = resolved;
            moved[at] = record;
            assert!(plan.check(&lock(&moved)).is_err(), "{record:?}");
        }
        // The mod locked `parent` with a `child` of another series: `parent` needs the game's, and
        // the mod's own crate keeps the one it had.
        let mut other = LOCKED;
        other[0] = ("child", "2.0.0", 'b', "");
        let plan = read(&text(&GAME), &[("mod_a", &asks[..2], text(&other))]).unwrap();
        let resolved = |own| {
            lock(&[
                GAME[0],
                other[0],
                LOCKED[1],
                ("own", "0.3.1", 'd', own),
                ("parent", "1.0.0", 'a', "'child 1.0.5'"),
            ])
        };
        plan.check(&resolved("'child 2.0.0'")).unwrap();
        assert!(plan.check(&resolved("'child 1.0.5'")).is_err());
    }

    #[test]
    fn a_mod_that_only_takes_an_older_crate_keeps_it_unless_the_game_needs_its_own() {
        // `child` differs from the game's, and `tied` is asked for at exactly one version.
        let tied = ("tied", "1.0.1", 'e', "");
        let locked = |parent| {
            let mut mod_a = LOCKED.to_vec();
            mod_a[3] = ("parent", "1.0.0", 'a', parent);
            [&mod_a[..], &[tied]].concat()
        };
        let plan = |parent| {
            let newer = ("tied", "1.0.2", 'f', "");
            let game = text(&[GAME[0], newer, ("parent", "1.0.0", 'a', parent)]);
            let asks = [("parent", "1"), ("own", "0.3"), ("tied", "=1.0.1")];
            read(&game, &[("mod_a", &asks, text(&locked(parent)))]).unwrap()
        };
        let resolved = |parent| {
            let mut packages = locked(parent);
            packages[0] = GAME[0];
            lock(&packages)
        };
        plan("'child'").check(&resolved("'child'")).unwrap();
        // The game's own `parent` was built with the newer one.
        let both = "'child', 'tied'";
        let refused = plan(both).check(&resolved(both)).unwrap_err();
        let said = refused.why("mod_a").unwrap();
        assert!(said.contains("only takes tied 1.0.1"), "{said}");
    }

    /// Three mods, of which one was locked with a `child` that the game's `parent` doesn't take. The
    /// others have crates of the game too, at other versions than the game's.
    #[test]
    fn only_the_mod_in_conflict_takes_the_games_versions() {
        let shared = ("shared", "2.1.0", 'd', "");
        let game = [GAME[0], GAME[1], shared];
        let asks = [("parent", "1"), ("own", "0.3")];
        let calm = |id| {
            text(&[
                ("mine", "0.1.0", '7', "'shared'"),
                ("shared", "2.0.0", '8', ""),
                (id, "0.0.0", ' ', "'mine'"),
            ])
        };
        let calm_asks = [("mine", "0.1")];
        let mods = [
            ("mod_b", &calm_asks[..], calm("mod_b")),
            ("mod_a", &asks[..], text(&LOCKED)),
            ("mod_c", &calm_asks[..], calm("mod_c")),
        ];
        let plan = read(&text(&game), &mods).unwrap();
        assert_eq!(plan.moved, BTreeSet::from(["mod_a".to_owned()]));
        assert!(plan.notes.iter().all(|note| note.starts_with("mod_a: ")));
        let seed = |pins: &RegistryLock| pins.seed("version=4\npackage=[]\n").unwrap();
        for owned in plan.owned.iter().filter(|owned| owned.id != "mod_a") {
            let own = RegistryLock::parse(&calm(&owned.id)).unwrap();
            assert_eq!(seed(&owned.pins), seed(&own), "{}", owned.id);
            assert!(owned.taken.is_empty());
        }
        // The one `shared` in the build is the one those two locked, not the game's.
        let all = seed(&plan.mods);
        assert!(all.contains("2.0.0") && !all.contains("2.1.0"), "{all}");
        let resolved = |shared| {
            lock(&[
                GAME[0],
                ("mine", "0.1.0", '7', "'shared'"),
                LOCKED[1],
                ("mod_b", "0.0.0", ' ', "'mine'"),
                ("mod_c", "0.0.0", ' ', "'mine'"),
                LOCKED[2],
                LOCKED[3],
                shared,
            ])
        };
        plan.check(&resolved(("shared", "2.0.0", '8', ""))).unwrap();
        assert!(plan.check(&resolved(shared)).is_err());
    }

    /// A mod's own crate also lists what only its tests use. That crate leaves the lock when another
    /// mod uses it at another version, and nothing may still point at it.
    #[test]
    fn a_crate_only_a_mods_tests_use_makes_way_for_another_mods_version() {
        let tool = |version, digit| ("tool", version, digit, "");
        let mut mod_a = LOCKED;
        mod_a[1] = ("mod_a", "0.0.0", ' ', "'own', 'parent', 'tool'");
        let mod_a = text(&[&mod_a[..], &[tool("1.0.1", '7')]].concat());
        let mod_b = text(&[tool("1.0.2", '8'), ("mod_b", "0.0.0", ' ', "'tool'")]);
        let asks = [("parent", "1"), ("own", "0.3")];
        let mods = [
            ("mod_a", &asks[..], mod_a),
            ("mod_b", &[("tool", "1")][..], mod_b),
        ];
        let plan = read(&text(&GAME), &mods).unwrap();
        assert_eq!(plan.moved, BTreeSet::from(["mod_a".to_owned()]));
        let resolved = [
            GAME[0],
            LOCKED[1],
            LOCKED[2],
            LOCKED[3],
            ("mod_b", "0.0.0", ' ', "'tool'"),
            tool("1.0.2", '8'),
        ];
        plan.check(&lock(&resolved)).unwrap();
    }

    /// A mod that has no conflict of its own gets one when the crate it shares with another moves.
    #[test]
    fn a_mod_follows_when_the_crate_it_shares_with_another_moves() {
        let alone = text(&[LOCKED[0], ("mod_b", "0.0.0", ' ', "'child'")]);
        let asks = [("child", "1")];
        let mods = [
            ("mod_b", &asks[..], alone),
            (
                "mod_a",
                &[("parent", "1"), ("own", "0.3")][..],
                text(&LOCKED),
            ),
        ];
        let moved = |mods| read(&text(&GAME), mods).unwrap().moved;
        assert!(moved(&mods[..1]).is_empty());
        let both = ["mod_a", "mod_b"].map(str::to_owned);
        assert_eq!(moved(&mods), BTreeSet::from(both));
    }

    /// The mod's features may add a crate to the game's version of one it locked at another: only
    /// one that is pinned.
    #[test]
    fn a_crate_taken_from_the_game_may_need_more_for_the_mod() {
        let feature = ("feature-only", "1.0.0", 'f', "");
        let game = text(&[GAME[0], feature, GAME[1]]);
        let plan = read(
            &game,
            &[("mod_a", &[("parent", "1"), ("own", "0.3")], text(&LOCKED))],
        )
        .unwrap();
        let resolved = |only| {
            let child = ("child", "1.0.5", 'c', "'feature-only'");
            lock(&[child, only, LOCKED[1], LOCKED[2], LOCKED[3]])
        };
        plan.check(&resolved(feature)).unwrap();
        for other in [
            ("feature-only", "1.0.1", 'f', ""),
            ("feature-only", "1.0.0", 'e', ""),
        ] {
            assert!(plan.check(&resolved(other)).is_err(), "{other:?}");
        }
    }

    #[test]
    fn a_mod_that_needs_a_newer_crate_than_the_game_has_is_refused_with_that_reason() {
        let mods = [("mod_a", &[("child", ">=1.0.6"), ("parent", "1")][..], {
            let mut newer = LOCKED;
            newer[0] = ("child", "1.0.6", 'b', "");
            text(&newer)
        })];
        let refused = read(&text(&GAME), &mods).err().unwrap();
        let said = refused.why("mod_a").unwrap();
        assert!(said.contains("child") && said.contains("1.0.5"), "{said}");
        // Another crate of the mod asks for it: Cargo then looks for a newer one itself.
        let plan = read(
            &text(&GAME),
            &[("mod_a", &[("parent", "1"), ("own", "0.3")], text(&LOCKED))],
        )
        .unwrap();
        let mut resolved = LOCKED;
        resolved[0] = ("child", "1.0.6", 'e', "");
        let again = plan.check(&lock(&resolved)).unwrap_err();
        assert_eq!(again.why("mod_a"), Some(said));
        assert_eq!(again.why("mod"), None);
    }

    #[test]
    fn mods_that_locked_different_versions_of_a_game_crate_build_together() {
        let game = text(&[("child", "1.0.5", 'c', "")]);
        let locked = |id, version, digit| {
            let packages = [("child", version, digit, ""), (id, "0.0.0", ' ', "'child'")];
            (id, &[("child", "1")][..], text(&packages))
        };
        let mods = [locked("mod_a", "1.0.3", 'a'), locked("mod_b", "1.0.4", 'b')];
        // Alone, each keeps the version it was locked with.
        assert!(read(&game, &mods[..1]).unwrap().notes.is_empty());
        let resolved = |version, digit| {
            lock(&[
                ("child", version, digit, ""),
                ("mod_a", "0.0.0", ' ', "'child'"),
                ("mod_b", "0.0.0", ' ', "'child'"),
            ])
        };
        let plan = read(&game, &mods).unwrap();
        plan.check(&resolved("1.0.5", 'c')).unwrap();
        assert!(plan.check(&resolved("1.0.4", 'b')).is_err());
    }

    #[test]
    fn missing_malformed_and_bad_checksum_locks_refuse_before_fetch() {
        let dir = tempfile::tempdir().unwrap();
        super::super::tests::write_bundle(dir.path(), "example", "");
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname='example'\nversion='1.0.0'\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\nitoa='1'\n").unwrap();
        let bundle = super::super::bundle_in(dir.path()).unwrap().unwrap();
        let projects = [Project::read(&bundle).unwrap()];
        let wanted = [Wanted {
            mod_id: "example".into(),
            parent: "example".into(),
            name: "itoa".into(),
            version: "1".into(),
            requirement: semver::VersionReq::parse("1").unwrap(),
        }];
        let game = "version=4\npackage=[]\n";
        let missing = Plan::read(game, &projects, &wanted).err().unwrap();
        let said = missing.why("example").unwrap();
        assert!(said.contains("has no Cargo.lock file"), "{said}");
        for (text, expected) in [
            ("version=4", "missing packages"),
            (
                "version=4\n[[package]]\nname='itoa'\nversion='1.0.18'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='bad'\n",
                "checksum",
            ),
        ] {
            std::fs::write(dir.path().join("Cargo.lock"), text).unwrap();
            let error = Plan::read(game, &projects, &wanted).err().unwrap();
            assert!(error.contains(expected), "{error}");
        }
        assert!(!dir.path().join("target").exists());
    }
}
