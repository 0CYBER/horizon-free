//! Resource limits and dependency validation shared by the publisher and readers.
use super::{Index, Project, Requirement, record};
use std::collections::{BTreeMap, HashMap, VecDeque};

pub(super) fn size(bytes: usize) -> Result<(), String> {
    if bytes as u64 > record::MAX_INDEX {
        return Err(format!("mod index exceeds {} bytes", record::MAX_INDEX));
    }
    Ok(())
}

/// Apply these bounds before serde allocates any lists, even for new fields. JSON syntax
/// and the schema are still checked by serde. Count encoded bytes, including escapes.
pub(super) fn document(text: &str) -> Result<(), String> {
    size(text.len())?;
    let mut depth = 0usize;
    let mut separators = 0usize;
    let mut string = None;
    let mut escaped = false;
    for (offset, byte) in text.bytes().enumerate() {
        if let Some(start) = string {
            if !escaped && byte == b'"' {
                string = None;
            } else {
                if offset - start >= 64 << 10 {
                    return Err("mod index string exceeds 64 KiB".into());
                }
                escaped = !escaped && byte == b'\\';
            }
            continue;
        }
        match byte {
            b'"' => string = Some(offset + 1),
            b'{' | b'[' => {
                depth += 1;
                if depth > 32 {
                    return Err("mod index nesting exceeds 32 levels".into());
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' => {
                separators += 1;
                if separators > 1 << 20 {
                    return Err("mod index contains too many entries".into());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Cap the work and storage of validation independent of JSON formatting.
pub(super) fn limits(index: &Index) -> Result<(), String> {
    if index.projects.len() > 4096 || index.revoked.len() > 16_384 {
        return Err("mod index contains too many projects or revocations".into());
    }
    let mut versions = 0;
    let mut requirements = 0;
    for p in &index.projects {
        versions += p.versions.len();
        if versions > 65_536 {
            return Err("mod index contains too many versions".into());
        }
        for v in &p.versions {
            requirements += v.requires.len() + v.dependencies.len() + v.optional_dependencies.len();
            if requirements > 65_536 {
                return Err("mod index contains too many requirements".into());
            }
        }
    }
    Ok(())
}

/// Stable coordinates until the reader removes all rejected versions in one pass.
type Build = (usize, usize);

/// One distinct dependency, shared by every version that names it.
struct Need<'a> {
    request: &'a Requirement,
    pinned: bool,
    users: Vec<Build>,
    available: usize,
}

impl Need<'_> {
    fn missing(&self, other_versions: bool) -> String {
        let r = self.request;
        if self.pinned {
            format!("needs {} {}, which is not in the index", r.id, r.version)
        } else if other_versions {
            format!(
                "needs {} {}, which no version in the index satisfies",
                r.id, r.version
            )
        } else {
            format!("{}: not in the index", r.id)
        }
    }
}

/// Resolve each pin once and each distinct semver range against just its project.
/// Losing a provider only affects the requirements it satisfied. A version disappears
/// when one of its requirements loses its last provider. Cycles with no missing
/// dependencies stay in the index, as they do under repeated filtering.
pub(super) fn dependency_errors(projects: &[Project]) -> Result<BTreeMap<Build, String>, String> {
    let mut by_id = HashMap::new();
    let mut remaining = Vec::with_capacity(projects.len());
    let mut pins = HashMap::new();
    let mut groups = HashMap::new();
    let mut needs = Vec::new();
    for (i, p) in projects.iter().enumerate() {
        by_id.insert(p.id.as_str(), i);
        remaining.push(p.versions.len());
        for (j, v) in p.versions.iter().enumerate() {
            pins.insert((p.id.as_str(), v.version.as_str()), j);
            let pinned = v.requires.iter().map(|r| (r, true));
            let ranges = v.dependencies.iter().map(|r| (r, false));
            for (r, pinned) in pinned.chain(ranges) {
                let key = (&r.id, &r.version, pinned.then_some(&r.sha256));
                let group = groups.entry(key).or_insert_with(|| {
                    needs.push(Need {
                        request: r,
                        pinned,
                        users: Vec::new(),
                        available: 0,
                    });
                    needs.len() - 1
                });
                needs[*group].users.push((i, j));
            }
        }
    }

    let mut waiting: HashMap<Build, Vec<usize>> = HashMap::new();
    let mut missing = VecDeque::new();
    let mut parsed = HashMap::new();
    let mut comparisons = 1_048_576usize;
    for (group, need) in needs.iter_mut().enumerate() {
        let r = need.request;
        let Some(&i) = by_id.get(r.id.as_str()) else {
            missing.push_back((group, need.missing(false)));
            continue;
        };
        let versions = &projects[i].versions;
        if need.pinned {
            let Some(&j) = pins.get(&(r.id.as_str(), r.version.as_str())) else {
                missing.push_back((group, need.missing(false)));
                continue;
            };
            if versions[j].file.sha256 != r.sha256 {
                missing.push_back((
                    group,
                    format!("{} {}: another file than the index's", r.id, r.version),
                ));
                continue;
            }
            waiting.entry((i, j)).or_default().push(group);
            need.available = 1;
            continue;
        }
        if versions.is_empty() {
            missing.push_back((group, need.missing(false)));
            continue;
        }
        let range = if r.version.is_empty() {
            semver::VersionReq::STAR
        } else if let Ok(range) = semver::VersionReq::parse(&r.version) {
            range
        } else {
            missing.push_back((
                group,
                format!("{}: bad version requirement {:?}", r.id, r.version),
            ));
            continue;
        };
        comparisons = comparisons
            .checked_sub(versions.len())
            .ok_or("mod index has too many dependency candidates")?;
        for (j, v) in versions.iter().enumerate() {
            if range == semver::VersionReq::STAR
                || parsed
                    .entry((i, j))
                    .or_insert_with(|| crate::dependencies::parse_version(&v.version).ok())
                    .as_ref()
                    .is_some_and(|version| range.matches(version))
            {
                waiting.entry((i, j)).or_default().push(group);
                need.available += 1;
            }
        }
        if need.available == 0 {
            missing.push_back((group, need.missing(true)));
        }
    }

    let mut errors = BTreeMap::new();
    while let Some((group, reason)) = missing.pop_front() {
        for (i, j) in std::mem::take(&mut needs[group].users) {
            let std::collections::btree_map::Entry::Vacant(slot) = errors.entry((i, j)) else {
                continue;
            };
            let p = &projects[i];
            slot.insert(format!("{} {}: {reason}", p.id, p.versions[j].version));
            remaining[i] -= 1;
            for dependent in waiting.remove(&(i, j)).unwrap_or_default() {
                let need = &mut needs[dependent];
                need.available -= 1;
                if need.available == 0 {
                    missing.push_back((dependent, need.missing(remaining[i] != 0)));
                }
            }
        }
    }
    Ok(errors)
}
