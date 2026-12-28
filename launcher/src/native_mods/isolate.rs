//! A mod that alone stops a build (it hooks code the build's Horizon doesn't have, or declares
//! the same support module as another mod) is left out, with the mods that need it, and the
//! build runs again without them: the player still gets a game with the others, and is told
//! which mods were left out and why.
use super::Bundle;
use crate::i18n::trf;
use horizon_platform::mod_package::{
    dependencies::{from_manifest, Dependency},
    manifest::Side,
    Manifest,
};
use std::collections::BTreeSet;

/// Why a mod was left out of a build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// It doesn't apply to, or compile on, the Horizon the build uses.
    OtherVersion,
    /// It declares the same support module, in the same file, as this mod.
    Clash(String),
    /// It needs this mod, which was left out.
    Needs(String),
    /// It doesn't fit the build, or works on another build only: what the player reads about it.
    Unfit(String),
    /// It was made for a newer build: what the player reads about it.
    Newer(String),
    /// The build tried it and stopped: what the player reads about it. None in a build kept from
    /// a launcher that didn't say why.
    DidNotBuild(Option<String>),
}

/// A mod left out of a build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub id: String,
    pub version: String,
    pub why: Why,
}

impl LeftOut {
    pub(super) fn new(bundle: &Bundle, why: Why) -> Self {
        Self {
            id: bundle.manifest.id.clone(),
            version: bundle.manifest.version.clone(),
            why,
        }
    }

    /// What the player reads.
    pub fn label(&self) -> String {
        match &self.why {
            Why::OtherVersion => trf(
                "{name} was left out: made for another Horizon version",
                &[("name", &self.id)],
            ),
            Why::Clash(other) => trf(
                "{name} was left out: clashes with {other}",
                &[("name", &self.id), ("other", other)],
            ),
            Why::Needs(other) => trf(
                "{name} was left out: it needs {other}, which was left out",
                &[("name", &self.id), ("other", other)],
            ),
            Why::Unfit(line) => trf(
                "{name} was left out of this build: {why}. It comes back when its author makes a version for this game.",
                &[("name", &self.id), ("why", line.trim_end_matches('.'))],
            ),
            Why::Newer(line) => trf(
                "{name} was left out of this build: {why}. It comes back when this instance is updated to the version it was made for.",
                &[("name", &self.id), ("why", line.trim_end_matches('.'))],
            ),
            Why::DidNotBuild(Some(why)) => why.clone(),
            Why::DidNotBuild(None) => super::fit::did_not_build(&self.id),
        }
    }

    /// How a build's `native-mods.json` keeps it (`left_out`).
    pub(super) fn to_json(&self) -> serde_json::Value {
        let (why, with) = match &self.why {
            Why::OtherVersion => ("other-version", None),
            Why::Clash(other) => ("clash", Some(other)),
            Why::Needs(other) => ("needs", Some(other)),
            Why::Unfit(line) => ("unfit", Some(line)),
            Why::Newer(line) => ("newer", Some(line)),
            Why::DidNotBuild(why) => ("did-not-build", why.as_ref()),
        };
        serde_json::json!({"id": self.id, "version": self.version, "why": why, "with": with})
    }

    pub(super) fn from_json(value: &serde_json::Value) -> Option<Self> {
        let with = || value["with"].as_str().map(str::to_owned);
        Some(Self {
            id: value["id"].as_str()?.to_owned(),
            version: value["version"].as_str()?.to_owned(),
            why: match value["why"].as_str()? {
                "clash" => Why::Clash(with()?),
                "needs" => Why::Needs(with()?),
                "unfit" => Why::Unfit(with()?),
                "newer" => Why::Newer(with()?),
                "did-not-build" => Why::DidNotBuild(with()),
                _ => Why::OtherVersion,
            },
        })
    }
}

/// A retry must not leave out a new dependent behind an earlier world warning.
/// Keep only the required edges, never a second copy of the packages.
#[derive(Default)]
pub(super) struct Requirements(std::cell::OnceCell<BTreeSet<(String, String)>>);

impl Requirements {
    pub(super) fn check<'a>(&self, mods: impl Iterator<Item = &'a Manifest>) -> Result<(), String> {
        let mut edges = BTreeSet::new();
        for m in mods {
            for dep in from_manifest(&m.dependencies, Side::Client) {
                if !dep.optional {
                    edges.insert((m.id.clone(), dep.id));
                }
            }
        }
        if let Err(now) = self.0.set(edges) {
            if self.0.get() != Some(&now) {
                return Err(crate::held_update::changed().into());
            }
        }
        Ok(())
    }
}

/// A native patch can transitively depend on a failed mod through a Wasm
/// library outside the hashed build inputs. Never share that executable with
/// an instance where the library has different required dependencies.
pub(super) fn cross_target_key(mods: &[&Manifest], side: Side) -> Option<String> {
    let mut edges = BTreeSet::new();
    for manifest in mods.iter().filter(|m| m.wasm.is_some()) {
        for dep in from_manifest(&manifest.dependencies, side) {
            if !dep.optional {
                edges.insert(format!("{}>{}", manifest.id, dep.id));
            }
        }
    }
    (!edges.is_empty()).then(|| edges.into_iter().collect::<Vec<_>>().join(","))
}

/// World guards and joint resolution must include Wasm and content dependents,
/// even though their crates do not appear in the native link graph.
pub(super) fn affected(left: &[LeftOut], mods: &[&Manifest], side: Side) -> Vec<LeftOut> {
    if left.is_empty() {
        return vec![];
    }
    let gone = left.iter().map(|l| l.id.clone()).collect::<Vec<_>>();
    let deps = mods
        .iter()
        .map(|m| (m.id.as_str(), from_manifest(&m.dependencies, side)))
        .collect::<Vec<_>>();
    let needs = deps
        .iter()
        .map(|(id, ds)| {
            (
                *id,
                ds.iter()
                    .filter(|d| !d.optional)
                    .map(|d| d.id.as_str())
                    .collect(),
            )
        })
        .collect::<Vec<_>>();
    let more = needing(&gone, &needs)
        .into_iter()
        .filter_map(|(id, needed)| {
            let m = mods.iter().find(|m| m.id == id)?;
            Some(LeftOut {
                id,
                version: m.version.clone(),
                why: Why::Needs(needed),
            })
        });
    left.iter().cloned().chain(more).collect()
}

/// `left` and, after them, every mod of `mods` that needs one of them (not optionally),
/// transitively, each once.
pub(super) fn with_dependents(left: &[LeftOut], mods: &[(&Bundle, &[Dependency])]) -> Vec<LeftOut> {
    let gone: Vec<String> = left.iter().map(|l| l.id.clone()).collect();
    let needs: Vec<_> = mods
        .iter()
        .map(|(bundle, deps)| {
            let needed = deps.iter().filter(|d| !d.optional);
            (
                bundle.manifest.id.as_str(),
                needed.map(|d| d.id.as_str()).collect(),
            )
        })
        .collect();
    let more = needing(&gone, &needs)
        .into_iter()
        .filter_map(|(id, needed)| {
            let (bundle, _) = mods.iter().find(|(bundle, _)| bundle.manifest.id == id)?;
            Some(LeftOut::new(bundle, Why::Needs(needed)))
        });
    left.iter().cloned().chain(more).collect()
}

/// [`with_dependents`] for an update that takes a new version of the mods `replaced`: what those
/// need is up to their new version.
pub(super) fn with_dependents_kept(
    left: &[LeftOut],
    mods: &[(&Bundle, &[Dependency])],
    replaced: impl Fn(&str) -> bool,
) -> Vec<LeftOut> {
    let mods: Vec<(&Bundle, &[Dependency])> = mods
        .iter()
        .map(|&(bundle, deps)| match replaced(&bundle.manifest.id) {
            true => (bundle, &[][..]),
            false => (bundle, deps),
        })
        .collect();
    with_dependents(left, &mods)
}

/// Every mod of `mods` (its id and the ids it needs) that needs one of `gone`, transitively, each
/// once and with the one it needs.
pub(crate) fn needing(gone: &[String], mods: &[(&str, Vec<&str>)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut gone: BTreeSet<String> = gone.iter().cloned().collect();
    loop {
        let next = mods.iter().find_map(|(id, deps)| {
            let needed = deps.iter().find(|d| gone.contains(**d))?;
            (!gone.contains(*id)).then(|| ((*id).to_owned(), (*needed).to_owned()))
        });
        let Some(next) = next else {
            return out;
        };
        gone.insert(next.0.clone());
        out.push(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn bundle(root: &Path, id: &str, modules: &[(&str, &str)]) -> Bundle {
        let dir = root.join(id);
        super::super::tests::write_bundle(&dir, id, "fn hook() {}");
        let path = dir.join(super::super::NATIVE_MANIFEST);
        let mut text = std::fs::read_to_string(&path).unwrap();
        for (file, name) in modules {
            text += &format!(
                "[[native.module]]\nid = \"m\"\nfile = \"{file}\"\nname = \"{name}\"\nsource = \"src/m.rs\"\n"
            );
        }
        std::fs::write(&path, text).unwrap();
        std::fs::write(dir.join("src/m.rs"), "pub fn helper() {}").unwrap();
        super::super::bundle_in(&dir).unwrap().unwrap()
    }

    #[test]
    fn saved_left_out_labels_use_one_period_and_newer_mods_suggest_an_instance_update() {
        let saved = serde_json::json!({
            "id": "greeter",
            "version": "1.0",
            "why": "unfit",
            "with": "It doesn't fit."
        });
        let mut left = LeftOut::from_json(&saved).unwrap();
        assert_eq!(
            left.label(),
            "greeter was left out of this build: It doesn't fit. It comes back when its author makes a version for this game."
        );

        left.why = Why::Newer("It was made for a newer build.".into());
        let mut saved = left.to_json();
        assert_eq!(saved["why"], "newer");
        assert_eq!(LeftOut::from_json(&saved), Some(left.clone()));
        assert_eq!(
            left.label(),
            "greeter was left out of this build: It was made for a newer build. It comes back when this instance is updated to the version it was made for."
        );

        saved["why"] = "future-kind".into();
        assert_eq!(LeftOut::from_json(&saved).unwrap().why, Why::OtherVersion);
    }

    /// A helper that breaks a rule of the format is the mod's own source, not
    /// a Horizon it doesn't fit: the build fails with the tool's diagnostic
    /// (which names the injection and the code) rather than leaving the mod out
    /// as "made for another Horizon version" (#13971).

    #[test]
    fn the_mods_needing_a_left_out_mod_go_too_but_not_optional_ones() {
        let root = super::super::tests::dir("isolate-deps");
        let [lib, addon, extra, maybe, other] =
            ["lib", "addon", "extra", "maybe", "other"].map(|id| bundle(&root, id, &[]));
        let dep = |id: &str, optional| Dependency {
            id: id.into(),
            requirement: semver::VersionReq::STAR,
            optional,
            features: Vec::new(),
            default_features: true,
            side: horizon_platform::mod_package::manifest::Side::Both,
            reason: None,
            url: None,
            order: mod_vocab::DependencyOrder::After,
        };
        let (on_lib, on_addon, maybe_lib) = (
            [dep("lib", false)],
            [dep("addon", false)],
            [dep("lib", true)],
        );
        let mods: Vec<(&Bundle, &[Dependency])> = vec![
            (&extra, &on_addon),
            (&lib, &[]),
            (&addon, &on_lib),
            (&maybe, &maybe_lib),
            (&other, &[]),
        ];
        let left = with_dependents(&[LeftOut::new(&lib, Why::Unfit("why".into()))], &mods);
        let ids: Vec<&str> = left.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["lib", "addon", "extra"]);
        assert_eq!(
            left[2].label(),
            "extra was left out: it needs addon, which was left out"
        );
        // A new version of the addon may not need the library any more: its own plan says.
        let unfit = [LeftOut::new(&lib, Why::Unfit("why".into()))];
        let kept = with_dependents_kept(&unfit, &mods, |id| id == "addon");
        assert_eq!(kept, unfit);
        // What a build's record keeps reads back the same.
        let did_not_build = LeftOut::new(&other, Why::DidNotBuild(Some("It broke.".into())));
        for l in left.iter().chain([&did_not_build]) {
            assert_eq!(LeftOut::from_json(&l.to_json()).as_ref(), Some(l));
        }
        assert_eq!(
            left[0].label(),
            "lib was left out of this build: why. It comes back when its author makes a version for this game."
        );
    }
}
