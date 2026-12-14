//! `ResourceFilterSection`: the `filter` section of a data pack's
//! `pack.mcmeta`. Its `block` patterns hide the matching files of every pack
//! below it, the game's own data included, as `MultiPackResourceManager`
//! pushes each pack's filter into every namespace's `FallbackResourceManager`
//! (`PackEntry.filterAll`).
use crate::pattern::Pattern;

/// One pack's filter: its `block` list of `IdentifierPattern`s.
#[derive(Clone, Debug)]
pub struct PackFilter {
    block: Vec<(Option<Pattern>, Option<Pattern>)>,
    /// The section as written, to compare and hash filters by.
    source: String,
}
impl PartialEq for PackFilter {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}
impl std::hash::Hash for PackFilter {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.source.hash(state);
    }
}
impl PackFilter {
    /// `ResourceFilterSection.CODEC` over a `pack.mcmeta`: `None` when it has
    /// no `filter` section, or when the section doesn't decode (no `block`
    /// list, an entry that isn't an object, a pattern that isn't a string or
    /// doesn't compile): `MultiPackResourceManager.getPackFilterSection` logs
    /// that and loads the pack unfiltered.
    pub fn from_meta(pack: &str, meta: &serde_json::Value) -> Option<Self> {
        let section = meta.get("filter")?;
        let parsed = section["block"].as_array().and_then(|block| {
            block
                .iter()
                .map(|entry| {
                    let entry = entry.as_object()?;
                    let pattern = |key: &str| match entry.get(key) {
                        None => Some(None),
                        Some(serde_json::Value::String(s)) => Pattern::new(s).map(Some),
                        Some(_) => None,
                    };
                    Some((pattern("namespace")?, pattern("path")?))
                })
                .collect::<Option<Vec<_>>>()
        });
        let Some(block) = parsed else {
            log::error!("Failed to get filter section from pack {pack}");
            return None;
        };
        Some(Self {
            block,
            source: section.to_string(),
        })
    }
    /// `ResourceFilterSection.isNamespaceFiltered`: any entry's namespace
    /// pattern finds a match (an entry without one matches every namespace).
    fn namespace_filtered(&self, namespace: &str) -> bool {
        self.block
            .iter()
            .any(|(ns, _)| ns.as_ref().is_none_or(|p| p.is_match(namespace)))
    }
    /// `ResourceFilterSection.isPathFiltered`, over every entry, independently
    /// of which entry matched the namespace.
    fn path_filtered(&self, path: &str) -> bool {
        self.block
            .iter()
            .any(|(_, p)| p.as_ref().is_none_or(|p| p.is_match(path)))
    }
    /// Whether a lower pack's file `<namespace>/<path>` (`path` with its
    /// folder and extension, `recipe/stick.json`) is hidden:
    /// `MultiPackResourceManager` gives the pack's path filter to a
    /// namespace's manager only when the namespace is filtered.
    pub fn hides(&self, namespace: &str, path: &str) -> bool {
        self.namespace_filtered(namespace) && self.path_filtered(path)
    }
    /// [`Self::hides`] for a pack file `data/<namespace>/<path>`; other files
    /// (`pack.mcmeta`, `assets/`) are never hidden by a data pack's filter.
    pub fn hides_file(&self, file: &str) -> bool {
        file.strip_prefix("data/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(namespace, path)| self.hides(namespace, path))
    }
    /// [`Self::hides`] for a resource id `<namespace>:<path>` under
    /// `data/<namespace>/<folder>/<path><ext>`.
    pub fn hides_resource(&self, folder: &str, id: &str, ext: &str) -> bool {
        id.split_once(':').is_some_and(|(namespace, path)| {
            self.hides(namespace, &format!("{folder}/{path}{ext}"))
        })
    }
}

/// Whether any of `filters` hides `<namespace>/<path>`.
pub fn any_hides(filters: &[PackFilter], namespace: &str, path: &str) -> bool {
    filters.iter().any(|f| f.hides(namespace, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(json: &str) -> Option<PackFilter> {
        PackFilter::from_meta("test", &serde_json::from_str(json).unwrap())
    }

    #[test]
    fn namespace_and_path_patterns_match_independently() {
        // Vanilla tests the namespace against every entry and the path
        // against every entry: these two entries also hide `a:y` and `b:x`.
        let f = filter(
            r#"{"filter":{"block":[{"namespace":"^a$","path":"^x"},{"namespace":"^b$","path":"^y"}]}}"#,
        )
        .unwrap();
        assert!(f.hides("a", "x.json"));
        assert!(f.hides("a", "y.json"));
        assert!(f.hides("b", "x.json"));
        assert!(!f.hides("c", "x.json"));
        assert!(!f.hides("a", "z.json"));
        // An unanchored pattern finds a match anywhere (`Pattern.asPredicate`).
        let f = filter(r#"{"filter":{"block":[{"path":"recipe/"}]}}"#).unwrap();
        assert!(f.hides_file("data/minecraft/recipe/stick.json"));
        assert!(f.hides_file("data/other/recipe/a/b.json"));
        assert!(!f.hides_file("data/minecraft/loot_table/a.json"));
        assert!(!f.hides_file("pack.mcmeta"));
    }

    #[test]
    fn a_section_that_does_not_decode_filters_nothing() {
        assert!(filter(r#"{"pack":{}}"#).is_none());
        assert!(filter(r#"{"filter":{}}"#).is_none());
        assert!(filter(r#"{"filter":{"block":[{"path":3}]}}"#).is_none());
        assert!(filter(r#"{"filter":{"block":["x"]}}"#).is_none());
        // An empty list decodes and hides nothing.
        assert!(
            !filter(r#"{"filter":{"block":[]}}"#)
                .unwrap()
                .hides("a", "b")
        );
    }
}
