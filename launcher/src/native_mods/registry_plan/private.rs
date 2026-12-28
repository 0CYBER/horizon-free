//! A lock authorises a private package only along a path from a real manifest
//! request. Two paths may converge at a shared package, never at a crate name.
use super::{meets, same_crate, Identity, ModEdges, Owned, RegistryLock, Wanted};
use crate::i18n::trf;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Private {
    /// A set per Cargo compatibility line. Includes singleton sets when different
    /// features of the same version are enabled by different mods.
    lines: Vec<Line>,
    wanted: Vec<Wanted>,
    users: BTreeSet<String>,
    /// Seed identical releases with all their locked feature edges, regardless
    /// of project order. Validation checks actual paths again after resolution.
    features: ModEdges,
}

struct Line {
    versions: BTreeSet<Identity>,
    eligible: Vec<Identity>,
}

/// Start only at declared registry edges of local crates reachable from the
/// mod. An orphan, a dev-only dependency removed on staging or a sibling's
/// lock entry must not be a source of versions or feature edges.
fn declarations<'a>(
    owner: &Owned,
    lock: &'a RegistryLock,
    wanted: &'a [Wanted],
) -> Vec<(&'a Identity, &'a Wanted, &'a Identity)> {
    let mut pending: Vec<_> = lock
        .local
        .keys()
        .filter(|id| id.name == owner.root)
        .collect();
    let mut seen = BTreeSet::new();
    let mut direct = Vec::new();
    while let Some(parent) = pending.pop() {
        if !seen.insert(parent) {
            continue;
        }
        for edge in &lock.local[parent].edges {
            if edge.source.is_empty() {
                if owner.pins.local.keys().any(|pin| pin.name == edge.name) {
                    pending.push(edge);
                }
                continue;
            }
            for ask in wanted.iter().filter(|ask| {
                ask.mod_id == owner.id && ask.parent == parent.name && meets(edge, ask)
            }) {
                direct.push((parent, ask, edge));
            }
        }
    }
    direct
}

fn undeclared(owner: &Owned, parent: &Identity, edge: &Identity) -> String {
    trf(
        "{mod}: Cargo.lock does not declare {crate} {version} as a dependency of {parent}.",
        &[
            ("mod", &owner.id),
            ("crate", &edge.name),
            ("version", &edge.version.to_string()),
            ("parent", &parent.name),
        ],
    )
}

impl Private {
    pub(super) fn read(
        game: &RegistryLock,
        owners: &[Owned],
        wanted: &[Wanted],
    ) -> Result<Self, String> {
        if owners.len() < 2 {
            return Ok(Self::default());
        }
        let mut lines: Vec<(BTreeSet<Identity>, BTreeSet<&str>)> = Vec::new();
        let mut declared = Vec::new();
        for owner in owners {
            let direct = declarations(owner, &owner.pins, wanted);
            let reached = owner
                .pins
                .used(direct.iter().map(|(_, _, id)| (*id).clone()));
            declared.extend(direct);
            for id in reached {
                if !id.version.pre.is_empty()
                    || game.local.keys().any(|own| own.name == id.name)
                    || game.packages.keys().any(|own| same_crate(own, &id))
                {
                    continue;
                }
                if let Some((versions, users)) = lines.iter_mut().find(|(versions, _)| {
                    versions.first().is_some_and(|other| same_crate(other, &id))
                }) {
                    versions.insert(id);
                    users.insert(&owner.id);
                } else {
                    lines.push((BTreeSet::from([id]), BTreeSet::from([owner.id.as_str()])));
                }
            }
        }
        let mut result = Self::default();
        for (versions, users) in lines {
            if users.len() < 2 {
                continue;
            }
            let requests: Vec<_> = declared
                .iter()
                .filter(|(_, _, id)| versions.contains(*id))
                .map(|(_, ask, _)| *ask)
                .collect();
            let name = &versions.first().expect("a version").name;
            let eligible: Vec<_> = versions
                .iter()
                .filter(|id| requests.iter().all(|ask| meets(id, ask)))
                .cloned()
                .collect();
            if eligible.is_empty() {
                let requirements = requests
                    .iter()
                    .map(|ask| format!("{}: {}", ask.mod_id, ask.version))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(trf(
                    "Cargo needs one version of {crate} for these mods, but none of their pinned versions meets all the requirements ({requirements}). The authors need to agree on a version.",
                    &[("crate", name), ("requirements", &requirements)],
                ));
            }
            // Keep the losing pins as well: they prove which incoming edges may
            // change. Cargo checks transitive requirements against the index.
            result.users.extend(users.into_iter().map(str::to_owned));
            result.lines.push(Line { versions, eligible });
        }
        if !result.lines.is_empty() {
            result.wanted = wanted.to_vec();
            for owner in owners {
                let roots = declarations(owner, &owner.pins, wanted);
                let used = owner
                    .pins
                    .used(roots.into_iter().map(|(_, _, pin)| pin.clone()));
                for id in used {
                    if result.lines.iter().any(|line| line.versions.contains(&id)) {
                        let edges = owner.pins.packages[&id].edges.iter().cloned();
                        result.features.entry(id).or_default().extend(edges);
                    }
                }
            }
        }
        Ok(result)
    }

    pub(super) fn seed(&self, seed: &mut RegistryLock, choices: &BTreeMap<Identity, Identity>) {
        for (id, edges) in &self.features {
            if let Some(record) = seed.packages.get_mut(id) {
                record.edges.clone_from(edges);
            }
        }
        seed.select_private(choices);
    }

    pub(super) fn choices(
        &self,
        resolved: Option<&RegistryLock>,
    ) -> Result<BTreeMap<Identity, Identity>, String> {
        let mut choices = BTreeMap::new();
        for Line { versions, eligible } in &self.lines {
            let Some(chosen) = eligible
                .iter()
                .rev()
                .find(|id| resolved.is_none_or(|lock| lock.packages.contains_key(*id)))
            else {
                if let Some(id) = versions
                    .iter()
                    .find(|id| resolved.is_some_and(|lock| lock.packages.contains_key(*id)))
                {
                    return Err(trf(
                        "Cargo.lock: {crate} {version} does not meet the mods' requirements.",
                        &[("crate", &id.name), ("version", &id.version.to_string())],
                    ));
                }
                continue;
            };
            for id in versions {
                if id != chosen && resolved.is_some_and(|lock| lock.packages.contains_key(id)) {
                    return Err(trf(
                        "{dep} is required at conflicting versions ({first} and {second}).",
                        &[
                            ("dep", &id.name),
                            ("first", &id.version.to_string()),
                            ("second", &chosen.version.to_string()),
                        ],
                    ));
                }
                choices.insert(id.clone(), chosen.clone());
            }
        }
        Ok(choices)
    }

    /// A registry parent's own requirements aren't in Cargo.lock. Cargo may
    /// reject the highest common seed because that parent requires a lower
    /// release. Only step down the *named* line on a resolver conflict, never
    /// on a checksum, fetch, cancellation or validation error. Every attempt
    /// still starts from complete, installed records, not an unlocked update.
    pub(super) fn lower(&self, error: &str, choices: &mut BTreeMap<Identity, Identity>) -> bool {
        for Line { versions, eligible } in &self.lines {
            let current = &choices[&eligible[0]];
            if !error.contains(&format!(
                "failed to select a version for `{}`",
                current.name
            )) {
                continue;
            }
            if let Some(next) = eligible.iter().rev().find(|id| *id < current) {
                for id in versions {
                    choices.insert(id.clone(), next.clone());
                }
                return true;
            }
        }
        false
    }

    pub(super) fn changes(
        &self,
        owners: &[Owned],
        resolved: &RegistryLock,
    ) -> Result<Vec<String>, String> {
        let choices = self.choices(Some(resolved))?;
        let mut changes = Vec::new();
        if choices.iter().all(|(pin, id)| pin == id) {
            return Ok(changes);
        }
        for owner in owners.iter().filter(|o| self.users.contains(&o.id)) {
            // Staging removes dev dependencies. A version still present for another
            // mod need not be reachable from this mod in the workspace.
            let used = |lock: &RegistryLock| {
                let roots = declarations(owner, lock, &self.wanted);
                lock.used(roots.into_iter().map(|(_, _, pin)| pin.clone()))
            };
            let staged = used(resolved);
            for pin in used(&owner.pins) {
                if let Some(id) = choices
                    .get(&pin)
                    .filter(|id| **id != pin && staged.contains(*id))
                {
                    changes.push(format!("{}: {} {}, shared with another mod, instead of {} from the mod's Cargo.lock", owner.id, id.name, id.version, pin.version));
                }
            }
        }
        Ok(changes)
    }

    /// Walk the two graphs in step. A moved target is a hand-off to its
    /// supplier, not permission to copy dependencies from a different version.
    pub(super) fn witnesses(
        &self,
        owner: &Owned,
        resolved: &RegistryLock,
        choices: &BTreeMap<Identity, Identity>,
        supplied: &mut ModEdges,
    ) -> Result<BTreeSet<Identity>, String> {
        if !self.users.contains(&owner.id) {
            return Ok(BTreeSet::new());
        }
        let direct = declarations(owner, &owner.pins, &self.wanted);
        let mut pending = Vec::new();
        let mut shared = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut local: Vec<_> = resolved
            .local
            .keys()
            .filter(|id| id.name == owner.root)
            .collect();
        while let Some(parent) = local.pop() {
            if !seen.insert(parent) {
                continue;
            }
            for edge in &resolved.local[parent].edges {
                if edge.source.is_empty() {
                    if self
                        .wanted
                        .iter()
                        .any(|ask| ask.mod_id == owner.id && ask.parent == edge.name)
                        || owner.pins.local.keys().any(|pin| pin.name == edge.name)
                    {
                        // A local package may have changed its own version without
                        // changing the path edge. Registry identities stay exact.
                        if !owner.pins.local.iter().any(|(from, pin)| {
                            from.name == parent.name
                                && pin
                                    .edges
                                    .iter()
                                    .any(|to| to.source.is_empty() && to.name == edge.name)
                        }) {
                            return Err(undeclared(owner, parent, edge));
                        }
                        local.push(edge);
                    }
                    continue;
                }
                let held = direct.iter().find(|(from, ask, pin)| {
                    from.name == parent.name
                        && meets(edge, ask)
                        && choices.get(*pin).unwrap_or(pin) == edge
                });
                if let Some((_, _, pin)) = held {
                    pending.push((*pin, edge));
                } else {
                    return Err(undeclared(owner, parent, edge));
                }
            }
        }
        while let Some((pin, id)) = pending.pop() {
            if choices.contains_key(id) {
                shared.insert(id.clone());
            }
            if id != pin || !seen.insert(id) {
                continue;
            }
            let Some(record) = owner.pins.packages.get(id) else {
                continue;
            };
            let edges = &resolved.packages[id].edges;
            supplied.entry(id.clone()).or_default().extend(
                record
                    .edges
                    .iter()
                    .map(|edge| choices.get(edge).unwrap_or(edge).clone()),
            );
            for old in record.edges.iter().filter(|old| !old.source.is_empty()) {
                if let Some(edge) = edges.get(choices.get(old).unwrap_or(old)) {
                    pending.push((old, edge));
                }
            }
        }
        Ok(shared)
    }
}
