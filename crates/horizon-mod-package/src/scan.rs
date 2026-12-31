//! The typed manifest input and game-code requirements shared by both uses scanners.
use crate::Manifest;
use mod_source::mod_uses::{self, DeclaredGameCode, ManifestUses, ModInput, ReadError};
use mod_surface::uses::{Entry, Origin, Used, Uses, game_fn_id, game_internal_id, game_loop_id};
use std::collections::BTreeMap;
use std::path::Path;

/// Read the mod's sources and manifest, refusing exact-build-only declarations.
pub fn read_mod_input(root: &Path) -> Result<ModInput, ReadError> {
    mod_uses::read_with_manifest(root, |path| {
        let manifest = Manifest::read_file(path).map_err(ReadError::Manifest)?;
        if let Some(why) = manifest.exact_build_reason() {
            return Err(ReadError::Exact(why));
        }
        let mut game_code = DeclaredGameCode::default();
        if let Some(native) = &manifest.native {
            game_code
                .functions
                .extend(native.mixin.iter().map(|row| row.target.clone()));
            game_code
                .loops
                .extend(native.r#loop.iter().map(|row| row.name.clone()));
        }
        game_code.internals.extend(
            manifest
                .internals
                .iter()
                .map(|row| (row.kind.clone(), row.path.clone())),
        );
        Ok(ManifestUses {
            manifest_names: manifest
                .capabilities
                .iter()
                .map(ToString::to_string)
                .collect(),
            game_code,
        })
    })
}

/// Include the declared game code using the selected build’s fingerprints.
pub fn attach_game_code(
    uses: &mut Uses,
    game_code: &DeclaredGameCode,
    game_fingerprints: &BTreeMap<String, String>,
) -> Result<(), String> {
    if game_code.is_empty() {
        return Ok(());
    }
    let required_ids = game_code
        .functions
        .iter()
        .map(|target| game_fn_id(target))
        .chain(game_code.loops.iter().map(|name| game_loop_id(name)))
        .chain(
            game_code
                .internals
                .iter()
                .map(|(kind, path)| game_internal_id(kind.as_deref().unwrap_or("any"), path)),
        );
    for id in required_ids {
        let Some(hash) = game_fingerprints.get(&id) else {
            return Err(format!("missing game-code fingerprint for {id}"));
        };
        uses.items.push(Used {
            entry: Entry {
                id,
                hash: hash.clone(),
                impls: Vec::new(),
                built: None,
                fields_hash: None,
                fields: Vec::new(),
                built_at: None,
                paths: Vec::new(),
                reached_from: Vec::new(),
                version: None,
            },
            origin: Origin::Manifest,
            note: None,
        });
    }
    uses.items.sort_by(|a, b| a.entry.id.cmp(&b.entry.id));
    uses.items.dedup_by(|a, b| a.entry.id == b.entry.id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_with_generics_finds_the_fingerprint_of_its_function() {
        let fingerprints = BTreeMap::from([
            (
                "game:fn:game::autosave::Game::tick".to_owned(),
                "h1".to_owned(),
            ),
            (
                "game:fn:game::access::<Level as LevelAccess>::block_state".to_owned(),
                "h2".to_owned(),
            ),
        ]);
        let game_code = DeclaredGameCode {
            functions: vec![
                "game::autosave::Game<'_>::tick".to_owned(),
                "game::access::<Level<'_> as crate::LevelAccess>::block_state".to_owned(),
            ],
            ..Default::default()
        };
        let mut uses = Uses { items: Vec::new() };
        attach_game_code(&mut uses, &game_code, &fingerprints).unwrap();
        let found: Vec<_> = uses
            .items
            .iter()
            .map(|used| (used.entry.id.as_str(), used.entry.hash.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "game:fn:game::access::<Level as LevelAccess>::block_state",
                    "h2"
                ),
                ("game:fn:game::autosave::Game::tick", "h1"),
            ]
        );
    }
}
