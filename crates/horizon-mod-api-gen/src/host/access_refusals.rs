//! Discover vocabulary error types implementing `AccessRefusal`.
use std::collections::BTreeSet;
use std::path::Path;
use syn::Item;

/// Preserve the original generated level access checks on both host routes.
pub(crate) fn expression(error: &str) -> String {
    match error.rsplit("::").next().map(str::trim) {
        Some("LevelReadError" | "LevelWriteError") => format!("{error}::Unavailable"),
        _ => format!("<{error} as mod_api::AccessRefusal>::access_refused()"),
    }
}

/// Collect the names of every vocabulary error type implementing `AccessRefusal`.
pub(crate) fn access_refusals(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    let dir = root.join("crates/horizon-mod-vocab/src");
    collect_access_refusals(&dir, &mut found)?;
    Ok(found)
}

fn collect_access_refusals(dir: &Path, found: &mut BTreeSet<String>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            collect_access_refusals(&path, found)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let source =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !source.contains("AccessRefusal") {
                continue;
            }
            let file = syn::parse_file(&source).map_err(|e| format!("{}: {e}", path.display()))?;
            collect_access_refusals_in_items(&file.items, found);
        }
    }
    Ok(())
}

fn collect_access_refusals_in_items(items: &[Item], found: &mut BTreeSet<String>) {
    for item in items {
        match item {
            Item::Impl(imp) => {
                if let Some((_, trait_path, _)) = &imp.trait_
                    && trait_path
                        .segments
                        .last()
                        .is_some_and(|seg| seg.ident == "AccessRefusal")
                    && let syn::Type::Path(type_path) = &*imp.self_ty
                    && let Some(seg) = type_path.path.segments.last()
                {
                    found.insert(seg.ident.to_string());
                }
            }
            Item::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    collect_access_refusals_in_items(inner, found);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_refusals_discovers_vocabulary_impls() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let found = access_refusals(&root).unwrap();
        assert!(found.contains("LevelReadError"), "{found:?}");
        assert!(found.contains("LevelWriteError"), "{found:?}");
        assert!(found.contains("AudioRefusal"), "{found:?}");
        let generated = super::super::game_forwarders(&root).unwrap();
        assert!(
            generated.contains("<AudioRefusal as mod_api::AccessRefusal>::access_refused()"),
            "open_audio_stream should refuse disallowed phases via AccessRefusal"
        );
    }

    #[test]
    fn access_refusal_scan_distinguishes_marked_and_unmarked_types() {
        let file = syn::parse_file(
            "pub enum Marked {} impl crate::AccessRefusal for Marked { fn access_refused() -> Self { unreachable!() } } pub enum Unmarked {}",
        )
        .unwrap();
        let mut found = BTreeSet::new();
        collect_access_refusals_in_items(&file.items, &mut found);
        assert!(found.contains("Marked"));
        assert!(!found.contains("Unmarked"));
    }
}
