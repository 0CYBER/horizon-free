//! Native hook targets come from definitions, not declaration file names.
use crate::catalog::Catalog;
use quote::ToTokens;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// Each top-level file in `game/native_hooks/` and any `include!("...")` files it pulls into
/// the same logical area module, paired with that area's stem.
pub(crate) fn area_files(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let top_level = horizon_game_discovery::native_hook_files(root)?;
    let top_set: BTreeSet<PathBuf> = top_level.iter().cloned().collect();
    let mut files = Vec::new();
    for path in top_level {
        let area = path.file_stem().unwrap().to_string_lossy().into_owned();
        let mut seen = BTreeSet::new();
        let mut pending = vec![path];
        while let Some(current) = pending.pop() {
            if !seen.insert(current.clone()) {
                continue;
            }
            let source =
                fs::read_to_string(&current).map_err(|e| format!("{}: {e}", current.display()))?;
            let parsed =
                syn::parse_file(&source).map_err(|e| format!("{}: {e}", current.display()))?;
            let dir = current.parent().expect("a source file has a folder");
            let mut included = Vec::new();
            for item in parsed.items {
                if let syn::Item::Macro(mac) = item
                    && mac.mac.path.is_ident("include")
                    && !mod_source::modules::test_only(&mac.attrs)
                    && let Ok(relative) = syn::parse2::<syn::LitStr>(mac.mac.tokens)
                {
                    let child = dir.join(relative.value());
                    if !top_set.contains(&child) {
                        included.push(child);
                    }
                }
            }
            for child in included.into_iter().rev() {
                pending.push(child);
            }
            files.push((area.clone(), current));
        }
    }
    Ok(files)
}

fn definitions(root: &Path) -> Result<BTreeMap<String, (String, syn::Signature)>, String> {
    let mut targets = BTreeMap::new();
    for (area, path) in area_files(root)? {
        let file = syn::parse_file(&fs::read_to_string(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        for item in file.items {
            let syn::Item::Impl(item) = item else {
                continue;
            };
            if item.trait_.is_some() {
                continue;
            }
            let ty = item.self_ty.to_token_stream().to_string().replace(' ', "");

            for member in item.items {
                let syn::ImplItem::Fn(method) = member else {
                    continue;
                };
                let name = method.sig.ident.to_string();
                if !name.starts_with("native_") {
                    continue;
                }
                let target = format!("horizon_client::game::native_hooks::{area}::{ty}::{name}");
                if targets
                    .insert(format!("{ty}::{name}"), (target, method.sig))
                    .is_some()
                {
                    return Err(format!("duplicate native hook definition: {name}"));
                }
            }
        }
    }
    Ok(targets)
}

pub(crate) fn resolve(root: &Path, catalog: &mut Catalog) -> Result<(), String> {
    let targets = definitions(root)?;
    for hook in &mut catalog.hooks {
        if hook
            .target
            .starts_with("horizon_client::game::native_hooks::")
        {
            let tail = hook
                .target
                .strip_prefix("horizon_client::game::native_hooks::")
                .unwrap();
            let name = tail.split("::").skip(1).collect::<Vec<_>>().join("::");
            let (target, signature) = targets
                .get(&name)
                .ok_or_else(|| format!("{}: no native definition", hook.name))?;
            if hook.stack_count.is_some() && hook.call.is_empty() {
                let output = signature.inputs.iter().find_map(|input| {
                    let syn::FnArg::Typed(input) = input else {
                        return None;
                    };
                    let syn::Pat::Ident(parameter) = &*input.pat else {
                        return None;
                    };
                    (Some(parameter.ident.to_string()).as_ref() == hook.out.as_ref())
                        .then_some(&*input.ty)
                });
                crate::catalog::validate_stack_count_output(&hook.name, output)
                    .map_err(|e| e.to_string())?;
            }
            hook.target = target.clone();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn every_catalog_target_resolves_and_missing_function_is_rejected() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut catalog = Catalog::load(&root).unwrap();

        let declared = Catalog::load_declarations(&root).unwrap();
        let wrong = declared
            .hooks
            .iter()
            .zip(&catalog.hooks)
            .filter(|(old, new)| old.target != new.target)
            .map(|(old, _)| old.name.as_str())
            .collect::<Vec<_>>();
        println!("{} corrected targets: {}", wrong.len(), wrong.join(", "));
        // Dispatch resolves named game methods and free render functions through the
        // same source parsers used for generation (including crate aliases).
        crate::sources(&root, crate::FillMode::Require).unwrap();
        crate::dispatch::render(&root, &catalog).unwrap();
        let hook = catalog
            .hooks
            .iter_mut()
            .find(|h| h.name == "anvil_craft_post")
            .unwrap();
        assert!(hook.target.contains("::base::"));
        hook.target.push_str("_nonexistent");
        assert!(
            resolve(&root, &mut catalog)
                .unwrap_err()
                .contains("no native definition")
        );
    }
}

#[cfg(test)]
#[test]
fn stack_count_rejects_inferred_non_stack_outputs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut catalog = Catalog::load(&root).unwrap();
    let hook = catalog
        .hooks
        .iter_mut()
        .find(|h| h.name == "can_equip")
        .unwrap();
    hook.stack_count = Some(crate::catalog::StackCount::Trim);
    assert!(
        resolve(&root, &mut catalog)
            .unwrap_err()
            .contains("mutable Vec<ItemStack>")
    );
}
