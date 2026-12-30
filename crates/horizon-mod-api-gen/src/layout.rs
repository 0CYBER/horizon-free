//! Native hook placement discovered from engine modules.
use crate::catalog::{Catalog, DECLARATIONS};
use std::{collections::BTreeMap, fs, path::Path};
use syn::Item;

/// The engine module of each native hook the catalog targets.
fn native_hook_areas(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut engine_areas = BTreeMap::new();
    for path in horizon_game_discovery::native_hook_files(root)? {
        let area = path.file_stem().unwrap().to_string_lossy().into_owned();
        let file = syn::parse_file(&fs::read_to_string(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        for item in file.items {
            if let Item::Impl(item) = item {
                for method in item.items {
                    if let syn::ImplItem::Fn(method) = method {
                        let name = method.sig.ident.to_string();
                        if name.starts_with("native_")
                            && let Some(previous) = engine_areas.insert(name.clone(), area.clone())
                            && previous != area
                        {
                            return Err(format!("{name}: found in both {previous} and {area}"));
                        }
                    }
                }
            }
        }
    }
    let mut areas = BTreeMap::new();
    for area in Catalog::modules(&root.join(DECLARATIONS))? {
        let path = root.join(DECLARATIONS).join(format!("{area}.rs"));
        let catalog = Catalog::parse(&[(
            path.display().to_string(),
            fs::read_to_string(&path).map_err(|e| e.to_string())?,
        )])?;
        for target in catalog.hooks.iter().map(|h| &h.target) {
            if target.starts_with("horizon_client::game::native_hooks::") {
                let name = target.rsplit("::").next().unwrap().to_owned();
                let engine_area = engine_areas.get(&name).ok_or_else(|| {
                    format!("{name}: catalog target is missing from engine modules")
                })?;
                areas.insert(name, engine_area.clone());
            }
        }
    }
    Ok(areas)
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_hooks_live_in_their_catalog_area() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let areas = super::native_hook_areas(&root).unwrap();
        let dir = root.join("crates/horizon-client/src/game/native_hooks");
        let mut found = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let file = syn::parse_file(&std::fs::read_to_string(&path).unwrap()).unwrap();
            for item in file.items {
                if let syn::Item::Impl(item) = item {
                    for method in item.items {
                        if let syn::ImplItem::Fn(method) = method {
                            let name = method.sig.ident.to_string();
                            if let Some(area) = areas.get(&name) {
                                assert_eq!(
                                    path.file_stem().unwrap().to_str().unwrap(),
                                    area,
                                    "{name}"
                                );
                                found.insert(name);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(found.len(), areas.len(), "a catalog target is missing");
    }
}
