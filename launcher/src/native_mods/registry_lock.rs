//! The trust boundary for a mod-owned registry lock. Never resolve missing pins online.
use super::stopped::{shown, shown_error};
use std::collections::BTreeMap;

const CRATES_IO: &str = horizon_addresses::CARGO_CRATES_IO_SOURCE;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Identity {
    pub name: String,
    pub version: semver::Version,
    pub source: String,
}

#[derive(Clone, Debug)]
pub(super) struct Record {
    checksum: Option<String>,
    pub(super) edges: std::collections::BTreeSet<Identity>,
    raw: toml::Table,
}

impl Record {
    /// Whether this crate needs the one `edge` names, but not that version of it.
    fn other_edge(&self, edge: &Identity) -> bool {
        !self.edges.contains(edge) && self.edges.iter().any(|own| own.name == edge.name)
    }

    /// Names every crates.io dependency in its lock entry with its version, for a lock that can
    /// hold two.
    fn seed(&self) -> toml::Value {
        let mut raw = self.raw.clone();
        let edges = self.edges.iter().filter(|edge| !edge.source.is_empty());
        let named = edges.map(|edge| format!("{} {}", edge.name, edge.version).into());
        let named: Vec<toml::Value> = named.collect();
        if named.is_empty() {
            raw.remove("dependencies");
        } else {
            raw.insert("dependencies".into(), named.into());
        }
        toml::Value::Table(raw)
    }
}

#[derive(Clone, Debug)]
struct Reference {
    name: String,
    version: Option<semver::Version>,
    source: Option<String>,
}

/// Whether Cargo gives a build only one of the two versions: a crate whose requirement one meets
/// usually takes the other.
fn compatible(a: &semver::Version, b: &semver::Version) -> bool {
    let kept = |v: &semver::Version| match (v.major, v.minor) {
        (0, 0) => (0, 0, v.patch),
        (0, minor) => (0, minor, 0),
        (major, _) => (major, 0, 0),
    };
    a.pre.is_empty() && b.pre.is_empty() && kept(a) == kept(b)
}

/// A crate two locks hold at versions a build can't have both of.
pub(super) fn same_crate(a: &Identity, b: &Identity) -> bool {
    a.name == b.name && a.source == b.source && compatible(&a.version, &b.version)
}

/// Whether the mod at `at`, which locked `pins`, can't be built beside the game's crates and the
/// other mods' as it is: a crate it holds at the game's version was resolved with another version
/// of one it needs, or it holds one of the game's crates at another version while another mod uses
/// a third, or the game's, of which Cargo builds only one. `used` are the crates each mod uses.
pub(super) fn conflicts(
    game: &RegistryLock,
    pins: &RegistryLock,
    used: &[std::collections::BTreeSet<Identity>],
    at: usize,
) -> bool {
    let of_game = |id: &Identity| game.packages.keys().any(|own| same_crate(own, id));
    used[at].iter().any(|id| match game.packages.get(id) {
        Some(own) => {
            let edges = pins.packages.get(id).map(|pin| &pin.edges);
            edges.is_some_and(|edges| edges.iter().any(|edge| own.other_edge(edge)))
        }
        None if of_game(id) => {
            let mut others = used.iter().flatten();
            others.any(|other| other != id && same_crate(other, id))
        }
        None => false,
    })
}

/// Edges that mods' own locks add to game-locked packages, by package.
pub(super) type ModEdges = BTreeMap<Identity, std::collections::BTreeSet<Identity>>;

#[derive(Clone, Debug, Default)]
pub(super) struct RegistryLock {
    pub packages: BTreeMap<Identity, Record>,
    pub(super) local: BTreeMap<Identity, Record>,
}

impl RegistryLock {
    /// Adding a launcher-owned local package must not re-resolve any original package.
    pub(super) fn unchanged_with_added_local(&self, mut next: Self, name: &str) -> bool {
        let Some(id) = next.local.keys().find(|id| id.name == name).cloned() else {
            return false;
        };
        next.local.remove(&id);
        for record in next.local.values_mut() {
            record.edges.remove(&id);
        }
        let same = |old: &BTreeMap<Identity, Record>, new: &BTreeMap<Identity, Record>| {
            old.iter()
                .map(|(id, row)| (id, &row.checksum, &row.edges))
                .eq(new.iter().map(|(id, row)| (id, &row.checksum, &row.edges)))
        };
        same(&self.packages, &next.packages) && same(&self.local, &next.local)
    }

    /// Parse untrusted lock records once; consumers use typed identities and edges.
    pub fn parse(text: &str) -> Result<Self, String> {
        let lock: toml::Table = text
            .parse()
            .map_err(|e| format!("Cargo.lock: {}", shown_error(&e)))?;
        let records = lock
            .get("package")
            .and_then(toml::Value::as_array)
            .ok_or("Cargo.lock: missing packages")?;
        let mut parsed = Self::default();
        let mut pending = Vec::new();
        for record in records {
            let table = record.as_table().ok_or("Cargo.lock: invalid package")?;
            let field = |key| {
                table
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .ok_or_else(|| format!("Cargo.lock: package missing {key}"))
            };
            let name = field("name")?.to_owned();
            // Names go into messages and into the launcher's own lock: only ones Cargo can write.
            let written = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
            if name.is_empty() || name.len() > 256 || !name.chars().all(written) {
                return Err(format!(
                    "Cargo.lock: {} isn't the name of a crate",
                    shown(&name)
                ));
            }
            let version = semver::Version::parse(field("version")?)
                .map_err(|e| format!("Cargo.lock: {name}: {}", shown_error(&e)))?;
            let source = match table.get("source") {
                None => String::new(),
                Some(value) if value.as_str() == Some(CRATES_IO) => CRATES_IO.to_owned(),
                Some(_) => {
                    return Err(format!(
                        "Cargo.lock: {name} {version}: only crates.io sources are allowed"
                    ))
                }
            };
            let checksum = if source.is_empty() {
                None
            } else {
                let checksum = field("checksum")?;
                if checksum.len() != 64
                    || !checksum
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err(format!(
                        "Cargo.lock: {name} {version}: invalid crates.io checksum"
                    ));
                }
                Some(checksum.to_owned())
            };
            let mut dependencies = Vec::new();
            if let Some(deps) = table.get("dependencies") {
                for dep in deps.as_array().ok_or("Cargo.lock: invalid dependencies")? {
                    let dep = dep
                        .as_str()
                        .ok_or("Cargo.lock: invalid dependency reference")?;
                    let parts: Vec<_> = dep.split_whitespace().collect();
                    if parts.is_empty() || parts.len() > 3 {
                        return Err(format!("Cargo.lock: invalid dependency {}", shown(dep)));
                    }
                    let version = parts
                        .get(1)
                        .map(|version| semver::Version::parse(version))
                        .transpose()
                        .map_err(|e| {
                            format!("Cargo.lock: dependency {}: {}", shown(dep), shown_error(&e))
                        })?;
                    let source = parts
                        .get(2)
                        .map(|source| {
                            source
                                .strip_prefix('(')
                                .and_then(|source| source.strip_suffix(')'))
                                .map(str::to_owned)
                                .ok_or("Cargo.lock: invalid dependency source")
                        })
                        .transpose()?;
                    dependencies.push(Reference {
                        name: parts[0].into(),
                        version,
                        source,
                    });
                }
            }
            let identity = Identity {
                name,
                version,
                source,
            };
            pending.push((identity.clone(), dependencies));
            let records = if identity.source.is_empty() {
                &mut parsed.local
            } else {
                &mut parsed.packages
            };
            if records
                .insert(
                    identity.clone(),
                    Record {
                        checksum,
                        edges: Default::default(),
                        raw: table.clone(),
                    },
                )
                .is_some()
            {
                return Err(format!(
                    "Cargo.lock: duplicate package {} {}",
                    identity.name, identity.version
                ));
            }
        }
        for (id, references) in pending {
            let mut edges = std::collections::BTreeSet::new();
            for dep in references {
                let matches: Vec<_> = parsed
                    .packages
                    .keys()
                    .chain(parsed.local.keys())
                    .filter(|id| {
                        id.name == dep.name
                            && dep.version.as_ref().is_none_or(|v| v == &id.version)
                            && dep
                                .source
                                .as_ref()
                                .is_none_or(|source| source == &id.source)
                    })
                    .collect();
                if matches.len() != 1 {
                    return Err(format!(
                        "Cargo.lock: ambiguous or missing dependency {}",
                        shown(&dep.name)
                    ));
                }
                edges.insert(matches[0].clone());
            }
            let records = match id.source.is_empty() {
                true => &mut parsed.local,
                false => &mut parsed.packages,
            };
            if let Some(record) = records.get_mut(&id) {
                record.edges = edges;
            }
        }
        Ok(parsed)
    }

    pub fn extend(&mut self, other: &Self) -> Result<(), String> {
        for (identity, record) in &other.packages {
            if let Some(previous) = self.packages.get(identity) {
                if previous.checksum != record.checksum {
                    return Err(format!(
                        "Cargo.lock: conflicting pins for {} {}",
                        identity.name, identity.version
                    ));
                }
            } else {
                self.packages.insert(identity.clone(), record.clone());
            }
        }
        Ok(())
    }

    /// Takes every crate the game also has from the game's lock, with its checksum: at the game's
    /// version when this lock's is compatible, and needing what the game's needs. The crates only
    /// this lock has stay exactly as they are. The game's other crates come along, so that Cargo
    /// takes them, not newer ones, for what a crate of the game needs in the mod alone. The
    /// versions of `kept` stay too. Returns the ones that moved, old to new.
    pub fn take_from_game(
        &mut self,
        game: &Self,
        kept: &std::collections::BTreeSet<Identity>,
    ) -> BTreeMap<Identity, Identity> {
        let mut moved = BTreeMap::new();
        let stays = |id: &Identity| game.packages.contains_key(id) || kept.contains(id);
        for id in self.packages.keys().filter(|id| !stays(id)) {
            if let Some(own) = game.packages.keys().find(|own| same_crate(own, id)) {
                moved.insert(id.clone(), own.clone());
            }
        }
        for old in moved.keys() {
            self.packages.remove(old);
        }
        for (id, record) in self.packages.iter_mut().chain(&mut self.local) {
            let own = game.packages.get(id);
            let mut edges = std::collections::BTreeSet::new();
            for edge in &record.edges {
                match own {
                    Some(own) if own.other_edge(edge) => {
                        let needs = own.edges.iter().filter(|need| need.name == edge.name);
                        edges.extend(needs.cloned());
                    }
                    _ => {
                        edges.insert(moved.get(edge).unwrap_or(edge).clone());
                    }
                }
            }
            record.edges = edges;
        }
        for (id, own) in &game.packages {
            if kept.iter().any(|kept| same_crate(kept, id)) {
                continue;
            }
            let held = self.packages.entry(id.clone());
            held.or_insert_with(|| own.clone());
        }
        // A crate of the game may need one this lock doesn't get: the SDK's own copy of a patched
        // crate, or the newer version of a kept one.
        let held: std::collections::BTreeSet<Identity> = self
            .packages
            .keys()
            .chain(self.local.keys())
            .cloned()
            .collect();
        self.keep_edges(|edge| held.contains(edge));
        moved
    }

    /// The crates this lock's own say a build of `asked` uses, those included.
    pub fn used(
        &self,
        asked: impl IntoIterator<Item = Identity>,
    ) -> std::collections::BTreeSet<Identity> {
        let mut pending: Vec<Identity> = asked.into_iter().collect();
        let mut used = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if let Some(record) = self.packages.get(&id) {
                if used.insert(id) {
                    pending.extend(record.edges.iter().cloned());
                }
            }
        }
        used
    }

    /// Cargo treats the edges of registry packages in its starting lock as hard pins.
    /// Merge before seeding, not just when checking Cargo's output. Only private
    /// targets can move, never a package the game uses or an SDK path.
    pub(super) fn select_private(&mut self, choices: &BTreeMap<Identity, Identity>) {
        if choices.is_empty() {
            return;
        }
        self.packages
            .retain(|id, _| choices.get(id).is_none_or(|selected| selected == id));
        for record in self.packages.values_mut().chain(self.local.values_mut()) {
            if record
                .edges
                .iter()
                .any(|edge| choices.get(edge).is_some_and(|new| new != edge))
            {
                record.edges = record
                    .edges
                    .iter()
                    .map(|edge| choices.get(edge).unwrap_or(edge).clone())
                    .collect();
            }
        }
    }

    /// Takes out the crates `unwanted` names, and what the others say of them.
    pub fn leave_out(&mut self, unwanted: impl Fn(&Identity) -> bool) {
        self.packages.retain(|id, _| !unwanted(id));
        self.keep_edges(|edge| edge.source.is_empty() || !unwanted(edge));
    }

    /// Drops the edges `held` doesn't name, those of the mod's own crate too.
    fn keep_edges(&mut self, held: impl Fn(&Identity) -> bool) {
        for record in self.packages.values_mut().chain(self.local.values_mut()) {
            record.edges.retain(&held);
        }
    }

    /// Authorize only same-version registry-to-SDK substitutions in mod-owned records.
    /// Game records keep their original edges, and the registry identity being replaced
    /// is removed so it cannot authorize a second, non-SDK copy of the patched crate.
    pub fn allow_game_patch_edges(
        &mut self,
        game: &Self,
        names: &std::collections::BTreeSet<String>,
    ) {
        let replacements: BTreeMap<_, _> = game
            .local
            .keys()
            .filter(|id| names.contains(&id.name))
            .map(|id| {
                (
                    Identity {
                        source: CRATES_IO.into(),
                        ..id.clone()
                    },
                    id.clone(),
                )
            })
            .collect();
        self.packages.retain(|id, _| !replacements.contains_key(id));
        for (id, record) in &mut self.packages {
            if game.packages.contains_key(id) {
                continue;
            }
            record.edges = record
                .edges
                .iter()
                .map(|edge| replacements.get(edge).unwrap_or(edge).clone())
                .collect();
        }
    }

    /// Compare resolved identities and checksums, and normalize Cargo's optional dependency
    /// qualifiers before comparing edges. Adding a second version qualifies existing edges.
    #[cfg(test)]
    pub fn check_resolution(&self, resolved: &Self, game: &Self) -> Result<(), String> {
        self.check_resolved(resolved, game, &ModEdges::new(), true)
    }

    /// A mod-only workspace may omit game packages and their inactive optional edges.
    #[cfg(test)]
    pub fn check_partial_resolution(&self, resolved: &Self, game: &Self) -> Result<(), String> {
        self.check_resolved(resolved, game, &ModEdges::new(), false)
    }

    /// As `check_partial_resolution`, letting game-locked packages carry the edges that
    /// [`Self::mod_edges`] authorised.
    pub fn check_partial_resolution_with(
        &self,
        resolved: &Self,
        game: &Self,
        extra: &ModEdges,
    ) -> Result<(), String> {
        self.check_resolved(resolved, game, extra, false)
    }

    fn check_resolved(
        &self,
        resolved: &Self,
        game: &Self,
        extra: &ModEdges,
        require_game: bool,
    ) -> Result<(), String> {
        // Cargo compiles every package in this workspace from source: the prebuilt game's
        // copies are reached only through the SDK's externs and are never relinked. So a
        // game-locked package may drop edges or gain the ones `mod_edges` authorised, but
        // never another edge, and no identity may change. A mod's own package may only drop
        // edges: those of the features that only the SDK or the mod's tests turned on in its lock.
        for (id, record) in resolved.packages.iter().chain(resolved.local.iter()) {
            let owners: Vec<_> = self
                .packages
                .iter()
                .chain(self.local.iter())
                .filter(|(old, _)| old.name == id.name)
                .collect();
            if owners.is_empty() {
                continue;
            }
            if !owners.iter().any(|(old, pin)| {
                *old == id
                    && if let Some(owner) = game.packages.get(id).or_else(|| game.local.get(id)) {
                        record.edges.iter().all(|edge| {
                            owner.edges.contains(edge)
                                || extra.get(id).is_some_and(|edges| edges.contains(edge))
                        })
                    } else {
                        record.edges.is_subset(&pin.edges)
                    }
            }) {
                let labels = |edges: &std::collections::BTreeSet<Identity>| {
                    edges
                        .iter()
                        .map(|edge| format!("{} {}", edge.name, edge.version))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                return Err(format!("Cargo.lock: game or pinned package {} moved or changed its dependency graph: [{}] -> [{}]", id.name, owners.iter().map(|(old, pin)| format!("{} {}: {}", old.name, old.version, labels(&pin.edges))).collect::<Vec<_>>().join("; "), labels(&record.edges)));
            }
        }
        for (id, record) in &resolved.packages {
            let Some(pin) = self.packages.get(id) else {
                let versions = game
                    .packages
                    .keys()
                    .filter(|old| old.name == id.name)
                    .map(|old| old.version.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "Cargo.lock: {} moved from [{}] to {}; resolution is not pinned by a mod lock",
                    id.name, versions, id.version
                ));
            };
            if pin.checksum != record.checksum {
                return Err(format!(
                    "Cargo.lock: checksum changed for {} {}",
                    id.name, id.version
                ));
            }
        }
        if !require_game {
            return Ok(());
        }
        for id in game.packages.keys().chain(game.local.keys()) {
            let Some(record) = resolved.packages.get(id).or_else(|| resolved.local.get(id)) else {
                let versions = resolved
                    .packages
                    .keys()
                    .filter(|new| new.name == id.name)
                    .map(|new| new.version.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "Cargo.lock: game crate {} moved from {} to [{}]",
                    id.name, id.version, versions
                ));
            };
            let original = game
                .packages
                .get(id)
                .or_else(|| game.local.get(id))
                .expect("game identity");
            if !record.edges.is_subset(&original.edges) {
                let labels = |edges: &std::collections::BTreeSet<Identity>| {
                    edges
                        .iter()
                        .map(|id| format!("{} {}", id.name, id.version))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                return Err(format!(
                    "Cargo.lock: game dependency graph changed for {} {}: [{}] -> [{}]",
                    id.name,
                    id.version,
                    labels(&original.edges),
                    labels(&record.edges)
                ));
            }
        }
        Ok(())
    }

    /// The mod's own crate, by its name.
    fn root(&self, name: &str) -> Option<&Identity> {
        self.local.keys().find(|id| id.name == name)
    }

    /// Every identity reachable from a mod's root crate, other mods' roots and `skip_local`
    /// packages excluded.
    fn closure(
        &self,
        mod_id: &str,
        root: &str,
        skip_local: &std::collections::BTreeSet<String>,
    ) -> Result<std::collections::BTreeSet<Identity>, String> {
        let root = self
            .root(root)
            .ok_or_else(|| format!("{mod_id}: staged Cargo.lock has no mod root"))?;
        let mut pending = vec![root.clone()];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let record = self
                .packages
                .get(&id)
                .or_else(|| self.local.get(&id))
                .ok_or_else(|| {
                    format!(
                        "{mod_id}: Cargo.lock needs {} {}, but doesn't list it",
                        id.name, id.version
                    )
                })?;
            pending.extend(
                record
                    .edges
                    .iter()
                    .filter(|dep| !dep.source.is_empty() || !skip_local.contains(&dep.name))
                    .cloned(),
            );
        }
        Ok(seen)
    }

    pub fn check_mod(
        &self,
        mod_id: &str,
        root: &str,
        skip_local: &std::collections::BTreeSet<String>,
        pins: &[&Self],
        shared: &std::collections::BTreeSet<Identity>,
    ) -> Result<(), String> {
        for id in self.closure(mod_id, root, skip_local)? {
            if !id.source.is_empty()
                && !shared.contains(&id)
                && !pins.iter().any(|lock| lock.packages.contains_key(&id))
            {
                let versions = pins
                    .iter()
                    .flat_map(|lock| lock.packages.keys())
                    .filter(|pin| pin.name == id.name)
                    .map(|pin| pin.version.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "{mod_id}: {} resolved to {}, but its own Cargo.lock pins [{}]",
                    id.name, id.version, versions
                ));
            }
        }
        Ok(())
    }

    /// The edges one mod's own lock adds to crates.io packages the game also locks, for the
    /// packages its crate reaches both in the staged resolution and in its own lock. Only edges
    /// to dependency names the game's record lacks, and only to crates.io packages: a mod's
    /// features may add a dependency, never move one the game resolved or reach an SDK-patched
    /// crate. Requiring the package to be reachable in the mod's own lock too only keeps honest
    /// locks consistent (Cargo writes no orphan records); it doesn't stop a hand-edited lock, and
    /// once two mods reach a package, either one's lock authorises edges on it. What protects
    /// the build is elsewhere: every crates.io package must still be pinned, with its checksum,
    /// by the game's lock or a mod's lock. Each mod needs its own pins outside the game and
    /// verified private subgraphs (`check_resolved`'s pin loop and `check_mod`);
    /// and these edges only accept an edge already in the lock Cargo wrote for the staged
    /// workspace, never add one.
    ///
    /// A crate of `taken`, which the mod locked at another version than the game's, has no record
    /// of what the mod's features add to the game's version. Such an edge has to lead to a crate
    /// the game or the mod pins; what the crate itself is, its checksum in the game's lock says.
    #[expect(
        clippy::too_many_arguments,
        reason = "one caller, and each is a list of its own that the resolution is checked against"
    )]
    pub fn mod_edges(
        &self,
        mod_id: &str,
        root: &str,
        skip_local: &std::collections::BTreeSet<String>,
        pins: &Self,
        game: &Self,
        taken: &std::collections::BTreeSet<Identity>,
        into: &mut ModEdges,
    ) -> Result<(), String> {
        // A lock without the mod's root records no path to anything: it adds no edges.
        let own = match pins.root(root) {
            Some(_) => pins.closure(mod_id, root, skip_local)?,
            None => return Ok(()),
        };
        for id in self.closure(mod_id, root, skip_local)? {
            if !own.contains(&id) {
                continue;
            }
            let (Some(owner), Some(pin)) = (game.packages.get(&id), pins.packages.get(&id)) else {
                continue;
            };
            let resolved = self.packages.get(&id).filter(|_| taken.contains(&id));
            let edges = &resolved.unwrap_or(pin).edges;
            let pinned =
                |id: &Identity| game.packages.contains_key(id) || pins.packages.contains_key(id);
            let added = edges.iter().filter(|edge| {
                !edge.source.is_empty()
                    && pinned(edge)
                    && owner.edges.iter().all(|old| old.name != edge.name)
            });
            into.entry(id).or_default().extend(added.cloned());
        }
        Ok(())
    }

    pub fn game_package_names(&self) -> std::collections::BTreeSet<String> {
        self.local.keys().map(|id| id.name.clone()).collect()
    }

    pub fn seed(&self, text: &str) -> Result<String, String> {
        let mut lock: toml::Table = text.parse().map_err(|e| format!("Cargo.lock: {e}"))?;
        let records = lock
            .get_mut("package")
            .and_then(toml::Value::as_array_mut)
            .ok_or("Cargo.lock: missing packages")?;
        records.retain(|record| record.get("source").is_none());
        // Even an unchanged parent may have named its dependency without a
        // version while its lock contained just one. In a combined seed that
        // name alone can be ambiguous (e.g. 0.3 and 0.4 installed together).
        records.extend(self.packages.values().map(Record::seed));
        Ok(lock.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lock(source: &str, checksum: &str) -> String {
        format!("version = 4\n[[package]]\nname = 'itoa'\nversion = '1.0.15'\nsource = '{source}'\nchecksum = '{checksum}'\n")
    }
    fn patched_graph(version: &str, registry: bool) -> String {
        let source = if registry {
            "source='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'"
        } else {
            ""
        };
        format!("version=4\n[[package]]\nname='allocator'\nversion='1.0.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'\ndependencies=['allocator-sys']\n[[package]]\nname='allocator-sys'\nversion='{version}'\n{source}\n")
    }

    #[test]
    fn a_lock_that_needs_a_crate_it_does_not_list_is_an_error() {
        let whole = RegistryLock::parse(&format!(
            "{}\n[[package]]\nname='ore'\nversion='1.0.0'\ndependencies=['itoa']\n",
            lock(CRATES_IO, &"a".repeat(64))
        ))
        .unwrap();
        let mut broken = whole.clone();
        broken.packages.clear();
        let none = std::collections::BTreeSet::new();
        let nothing = RegistryLock::default();
        let error = broken
            .check_mod("ore", "ore", &none, &[&nothing], &Default::default())
            .unwrap_err();
        assert!(error.contains("itoa 1.0.15"), "{error}");
        let edges = whole.mod_edges(
            "ore",
            "ore",
            &none,
            &broken,
            &nothing,
            &std::collections::BTreeSet::new(),
            &mut ModEdges::new(),
        );
        assert_eq!(edges.unwrap_err(), error);
    }

    #[test]
    fn isolated_game_patch_version_movement_is_refused() {
        let game =
            RegistryLock::parse("version=4\n[[package]]\nname='allocator-sys'\nversion='0.1.49'\n")
                .unwrap();
        let moved =
            RegistryLock::parse("version=4\n[[package]]\nname='allocator-sys'\nversion='0.1.50'\n")
                .unwrap();
        let error = game
            .check_resolution(&moved, &RegistryLock::default())
            .unwrap_err();
        assert!(error.contains("allocator-sys"), "{error}");
    }

    #[test]
    fn isolated_game_patch_registry_source_movement_is_refused() {
        let game =
            RegistryLock::parse("version=4\n[[package]]\nname='allocator-sys'\nversion='0.1.49'\n")
                .unwrap();
        let moved = RegistryLock::parse(&format!("version=4\n[[package]]\nname='allocator-sys'\nversion='0.1.49'\nsource='{CRATES_IO}'\nchecksum='{}'\n", "a".repeat(64))).unwrap();
        let error = game
            .check_resolution(&moved, &RegistryLock::default())
            .unwrap_err();
        assert!(error.contains("allocator-sys"), "{error}");
    }

    #[test]
    fn registry_to_game_owned_local_patch_is_pinned_and_movement_refuses_by_name() {
        let game = RegistryLock::parse(&patched_graph("0.1.49", false)).unwrap();
        game.check_resolution(&game, &RegistryLock::default())
            .unwrap();
        for (version, registry) in [("0.1.50", false), ("0.1.49", true)] {
            let moved = RegistryLock::parse(&patched_graph(version, registry)).unwrap();
            let error = game
                .check_resolution(&moved, &RegistryLock::default())
                .unwrap_err();
            assert!(error.contains("allocator-sys"), "{error}");
        }
    }

    #[test]
    fn game_version_movement_is_named_and_added_versions_are_allowed() {
        let game = RegistryLock::parse(&lock(CRATES_IO, &"a".repeat(64))).unwrap();
        let other =
            RegistryLock::parse(&lock(CRATES_IO, &"b".repeat(64)).replace("1.0.15", "0.4.8"))
                .unwrap();
        let mut allowed = game.clone();
        allowed.extend(&other).unwrap();
        allowed.check_resolution(&allowed, &game).unwrap();
        let error = allowed.check_resolution(&other, &game).unwrap_err();
        assert!(
            error.contains("itoa") && error.contains("1.0.15") && error.contains("0.4.8"),
            "{error}"
        );
    }

    #[test]
    fn a_local_game_edge_cannot_move_even_when_both_versions_remain_locked() {
        let registry = lock(CRATES_IO, &"a".repeat(64));
        let game = format!(
            "{registry}\n[[package]]\nname='game'\nversion='1.0.0'\ndependencies=['itoa']\n"
        );
        let old = RegistryLock::parse(&game).unwrap();
        let new_registry = lock(CRATES_IO, &"b".repeat(64)).replace("1.0.15", "0.4.8");
        let moved = format!(
            "{}\n{}",
            game.replace("dependencies=['itoa']", "dependencies=['itoa 0.4.8']"),
            new_registry.replace("version = 4\n", "")
        );
        let resolved = RegistryLock::parse(&moved).unwrap();
        let mut allowed = old.clone();
        allowed
            .extend(&RegistryLock::parse(&new_registry).unwrap())
            .unwrap();
        let error = allowed.check_resolution(&resolved, &old).unwrap_err();
        for detail in ["game", "itoa", "1.0.15", "0.4.8"] {
            assert!(error.contains(detail), "{error}");
        }
    }

    #[test]
    fn a_mod_cannot_borrow_another_mods_transitive_pin() {
        let owned = RegistryLock::parse(&lock(CRATES_IO, &"a".repeat(64))).unwrap();
        let other = lock(CRATES_IO, &"b".repeat(64)).replace("1.0.15", "0.4.8");
        let resolved = RegistryLock::parse(&format!(
            "{other}\n[[package]]\nname='mod'\nversion='1.0.0'\ndependencies=['itoa']\n"
        ))
        .unwrap();
        let error = resolved
            .check_mod(
                "example",
                "mod",
                &Default::default(),
                &[&owned],
                &Default::default(),
            )
            .unwrap_err();
        for detail in ["example", "itoa", "1.0.15", "0.4.8"] {
            assert!(error.contains(detail), "{error}");
        }
    }

    #[test]
    fn sdk_and_declared_mod_roots_are_opaque_to_a_mods_registry_lock() {
        let resolved = RegistryLock::parse(&format!("{}\n[[package]]\nname='mod'\nversion='1.0.0'\ndependencies=['sdk','other']\n[[package]]\nname='sdk'\nversion='1.0.0'\ndependencies=['itoa']\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['itoa']\n", lock(CRATES_IO, &"a".repeat(64)))).unwrap();
        resolved
            .check_mod(
                "example",
                "mod",
                &std::collections::BTreeSet::from(["sdk".into(), "other".into()]),
                &[],
                &Default::default(),
            )
            .unwrap();
    }

    #[test]
    fn source_and_checksum_boundary() {
        let checksum = "a".repeat(64);
        assert_eq!(
            RegistryLock::parse(&lock(CRATES_IO, &checksum))
                .unwrap()
                .packages
                .len(),
            1
        );
        for source in [
            "git+https://example.invalid/repo",
            "registry+https://example.invalid/index",
            "sparse+https://index.crates.io/",
        ] {
            assert!(RegistryLock::parse(&lock(source, &checksum))
                .unwrap_err()
                .contains("only crates.io"));
        }
        for checksum in ["", "no checksum", &"A".repeat(64), &"a".repeat(63)] {
            assert!(RegistryLock::parse(&lock(CRATES_IO, checksum))
                .unwrap_err()
                .contains("checksum"));
        }
        assert!(RegistryLock::parse("version = 4").is_err());
    }
    #[test]
    fn union_preserves_pins_and_refuses_conflicting_checksums() {
        let mut a = RegistryLock::parse(&lock(CRATES_IO, &"a".repeat(64))).unwrap();
        let same = a.clone();
        a.extend(&same).unwrap();
        assert_eq!(a.packages.len(), 1);
        let different = RegistryLock::parse(&lock(CRATES_IO, &"b".repeat(64))).unwrap();
        assert!(a.extend(&different).unwrap_err().contains("itoa 1.0.15"));
    }
}
