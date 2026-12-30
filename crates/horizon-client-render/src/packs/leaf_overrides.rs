//! Check whether active resource packs prevent leaf culling. Replacing a
//! vanilla leaf sprite or its metadata changes the view through the leaves
//! but keeps the faces the mesher works with.

use super::{Filter, Pack, Source, pack_files};
use crate::resource_source::LeafOverride;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

const VANILLA_LEAF_BLOCKS: &[&str] = &[
    "oak_leaves",
    "spruce_leaves",
    "birch_leaves",
    "jungle_leaves",
    "acacia_leaves",
    "dark_oak_leaves",
    "mangrove_leaves",
    "cherry_leaves",
    "azalea_leaves",
    "flowering_azalea_leaves",
    "pale_oak_leaves",
    "red_poplar_leaves",
    "orange_poplar_leaves",
    "yellow_poplar_leaves",
];

/// Whether any active resource pack overrides leaf blockstates, models or unknown leaf assets,
/// filters leaf assets out via `pack.mcmeta`, has CTM rules targeting leaves, or
/// cannot be opened/listed (fail-safe to `true`).
pub fn packs_override_leaves(packs: &[Pack]) -> bool {
    packs.iter().any(pack_overrides_leaves)
}

fn pack_overrides_leaves(pack: &Pack) -> bool {
    if header_override(pack).is_some() {
        return true;
    }
    let Ok(source) = pack.source.open() else {
        return true;
    };
    let Ok(files) = pack_files(pack, &source) else {
        return true;
    };
    listed_override(
        files
            .iter()
            .map(|(name, (_, source, inner))| (name.as_str(), source, inner.as_str())),
    )
    .is_some()
}

/// The leaf checks that need no file listing: a filter hiding leaf assets, or
/// a folder pack whose overlays cannot be read (fail-safe).
pub fn header_override(pack: &Pack) -> Option<LeafOverride> {
    if filter_blocks_leaves(&pack.filter) {
        return Some(LeafOverride::Filter);
    }
    if let Source::Dir(root) = &pack.source
        && verify_dir_readable(root, &pack.overlays).is_err()
    {
        return Some(LeafOverride::Unreadable);
    }
    None
}

/// Whether one pack's listed files override leaves: a leaf blockstate, model,
/// unknown leaf texture, or a CTM rule that targets them (or cannot be read).
/// `files` are resource names with the source and name that supply each.
pub fn listed_override<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a crate::resource_source::ResourceSource, &'a str)>,
) -> Option<LeafOverride> {
    for (name, file_source, inner) in files {
        if let Some(reason) = leaf_asset_override(name) {
            return Some(reason);
        }
        if is_ctm_properties_path(name) {
            let Ok(bytes) = file_source.read(inner) else {
                return Some(LeafOverride::Unreadable);
            };
            if ctm_properties_targets_leaves(name, &bytes) {
                return Some(LeafOverride::ConnectedTextures);
            }
        }
    }
    None
}

fn filter_blocks_leaves(filters: &[Filter]) -> bool {
    if filters.is_empty() {
        return false;
    }
    let blocked = |path: &str| filters.iter().any(|f| f.blocks(path));
    if blocked("assets/minecraft/models/block/leaves.json") {
        return true;
    }
    VANILLA_LEAF_BLOCKS.iter().any(|leaf| {
        blocked(&format!("assets/minecraft/blockstates/{leaf}.json"))
            || blocked(&format!("assets/minecraft/models/block/{leaf}.json"))
            || blocked(&format!("assets/minecraft/textures/block/{leaf}.png"))
            || blocked(&format!(
                "assets/minecraft/textures/block/{leaf}.png.mcmeta"
            ))
    })
}

fn verify_dir_readable(root: &Path, overlays: &[String]) -> io::Result<()> {
    // Ensure the pack root itself exists and is listable.
    fs::read_dir(root)?;
    for base in std::iter::once(root.to_path_buf()).chain(overlays.iter().map(|o| root.join(o))) {
        let assets = base.join("assets");
        match fs::symlink_metadata(&assets) {
            Ok(_) => {
                let mut active = BTreeSet::new();
                verify_walk(&assets, &mut active)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn verify_walk(dir: &Path, active: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    let canonical = fs::canonicalize(dir)?;
    if !active.insert(canonical.clone()) {
        return Ok(());
    }
    let entries = fs::read_dir(dir)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let is_dir = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        if is_dir {
            verify_walk(&path, active)?;
        }
    }
    active.remove(&canonical);
    Ok(())
}

fn is_leaf_token(token: &str) -> bool {
    let token = token.trim_start_matches('#');
    token
        .split('_')
        .any(|part| part.eq_ignore_ascii_case("leaves"))
}

// These are parts of BambooStalkBlock's multipart model. The mesher culls
// LeavesBlock faces, so changing the bamboo artwork cannot affect its canopy.
fn bamboo_foliage(stem: &str) -> bool {
    matches!(stem, "bamboo_small_leaves" | "bamboo_large_leaves")
}

fn leaf_asset_override(path: &str) -> Option<LeafOverride> {
    let (namespace, rel) = path.strip_prefix("assets/")?.split_once('/')?;
    if let Some(sub) = rel.strip_prefix("blockstates/") {
        let stem = sub.strip_suffix(".json").unwrap_or(sub);
        return stem
            .split('/')
            .any(is_leaf_token)
            .then_some(LeafOverride::Model);
    }
    let (stem, reason) = if let Some(sub) = rel.strip_prefix("models/block/") {
        (
            sub.strip_suffix(".json").unwrap_or(sub),
            LeafOverride::Model,
        )
    } else {
        let sub = rel.strip_prefix("textures/block/")?;
        let stem = sub.strip_suffix(".mcmeta").unwrap_or(sub);
        if let Some(sprite) = stem.strip_suffix(".png")
            && namespace == "minecraft"
            && VANILLA_LEAF_BLOCKS.contains(&sprite)
        {
            return None;
        }
        (
            stem.strip_suffix(".png").unwrap_or(stem),
            LeafOverride::Texture,
        )
    };
    if namespace == "minecraft" && bamboo_foliage(stem) {
        return None;
    }
    stem.split('/').any(is_leaf_token).then_some(reason)
}

fn is_ctm_properties_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("assets/") else {
        return false;
    };
    let Some((_, rel)) = rest.split_once('/') else {
        return false;
    };
    (rel.starts_with("optifine/ctm/") || rel.starts_with("mcpatcher/ctm/"))
        && rel.ends_with(".properties")
}

fn is_leaf_tile(token: &str) -> bool {
    let file = token.rsplit([':', '/']).next().unwrap_or(token);
    let stem = file.strip_suffix(".png").unwrap_or(file);
    if bamboo_foliage(stem)
        && horizon_optifine::ctm::sprite_path(token)
            == Some(format!("assets/minecraft/textures/block/{stem}.png"))
    {
        return false;
    }
    is_leaf_token(stem)
}

fn ctm_properties_targets_leaves(path: &str, bytes: &[u8]) -> bool {
    let text = String::from_utf8(bytes.to_vec())
        .unwrap_or_else(|e| e.into_bytes().iter().map(|&b| char::from(b)).collect());
    let props = horizon_optifine::Properties::parse(&text);
    let match_blocks = props.get("matchBlocks").filter(|v| !v.is_empty());
    let match_tiles = props.get("matchTiles").filter(|v| !v.is_empty());

    if let Some(blocks) = match_blocks {
        for m in horizon_optifine::BlockMatch::parse_list(blocks) {
            let name = m.id.rsplit(':').next().unwrap_or(&m.id);
            if is_leaf_token(name) {
                return true;
            }
        }
        // Also catch tag entries (e.g. `#minecraft:leaves`) or entries with non-standard syntax.
        for token in blocks.split_whitespace() {
            let base = token
                .split(':')
                .take_while(|part| !part.contains('='))
                .last()
                .unwrap_or(token);
            if is_leaf_token(base) {
                return true;
            }
        }
    }

    if let Some(tiles) = match_tiles {
        return tiles.split_whitespace().any(is_leaf_tile);
    }

    if match_blocks.is_none() {
        let file = path.rsplit('/').next().unwrap_or(path);
        let stem = file.strip_suffix(".properties").unwrap_or(file);
        return stem
            .strip_prefix("block_")
            .map_or_else(|| is_leaf_tile(stem), is_leaf_token);
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packs::{discover, resources_with_leaf_overrides, server_pack};
    use crate::resource_source::{LeafCullingSupport, ResourceSource};
    use std::io::Write;

    #[test]
    fn packs_override_leaves_distinguishes_non_leaf_and_leaf_packs() {
        let base = std::env::temp_dir().join(format!("horizon-leaf-packs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let vanilla = base.join("vanilla");
        fs::create_dir_all(&vanilla).unwrap();
        let packs_dir = base.join("packs");
        fs::create_dir_all(&packs_dir).unwrap();

        let mcmeta = br#"{"pack":{"description":"test","pack_format":97}}"#;
        let write_pack_dir = |name: &str, meta: &[u8], files: &[(&str, &[u8])]| -> Pack {
            let dir = packs_dir.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("pack.mcmeta"), meta).unwrap();
            for (rel, data) in files {
                let path = dir.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, data).unwrap();
            }
            discover(&vanilla, &packs_dir)
                .into_iter()
                .find(|p| p.id == format!("file/{name}"))
                .unwrap()
        };
        let write_zip = |name: &str, meta: &[u8], files: &[(&str, &[u8])]| -> PathBuf {
            let zip_path = base.join(name);
            let file = fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("pack.mcmeta", opts).unwrap();
            zip.write_all(meta).unwrap();
            for (rel, data) in files {
                zip.start_file(*rel, opts).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
            zip_path
        };

        // 1. Grass-only folder pack keeps leaf culling enabled.
        let grass_pack = write_pack_dir(
            "grass_only",
            mcmeta,
            &[
                ("assets/minecraft/textures/block/grass_block_top.png", b"g"),
                ("assets/minecraft/models/block/grass_block.json", b"{}"),
                (
                    "assets/minecraft/optifine/ctm/grass/grass.properties",
                    b"matchBlocks=grass_block\nmethod=fixed\ntiles=0\n",
                ),
            ],
        );
        assert!(!packs_override_leaves(std::slice::from_ref(&grass_pack)));

        // 2. Grass-only zip pack keeps leaf culling enabled.
        let grass_zip_path = write_zip(
            "grass_only.zip",
            mcmeta,
            &[("assets/minecraft/textures/block/grass_block_side.png", b"g")],
        );
        let grass_server = server_pack(1, &grass_zip_path).unwrap();
        assert!(!packs_override_leaves(&[grass_pack.clone(), grass_server]));

        let bamboo = write_pack_dir(
            "bamboo",
            mcmeta,
            &[
                (
                    "assets/minecraft/models/block/bamboo_small_leaves.json",
                    b"{}",
                ),
                (
                    "assets/minecraft/textures/block/bamboo_large_leaves.png",
                    b"b",
                ),
                (
                    "assets/minecraft/optifine/ctm/bamboo.properties",
                    b"matchTiles=minecraft:block/bamboo_small_leaves\nmethod=fixed\ntiles=0\n",
                ),
                (
                    "assets/minecraft/optifine/ctm/bamboo_large_leaves.properties",
                    b"method=fixed\ntiles=0\n",
                ),
            ],
        );
        assert!(!packs_override_leaves(std::slice::from_ref(&bamboo)));

        let check_reason = |pack: &Pack, reason| {
            let (_, support) = resources_with_leaf_overrides(
                ResourceSource::directory(vanilla.clone()),
                &[grass_pack.clone(), pack.clone()],
            )
            .unwrap();
            assert_eq!(
                support,
                LeafCullingSupport::Blocked {
                    pack: pack.id.as_str().into(),
                    reason,
                }
            );
        };

        // 3. Leaf blockstate override disables leaf culling.
        let leaf_bs = write_pack_dir(
            "leaf_bs",
            mcmeta,
            &[("assets/minecraft/blockstates/oak_leaves.json", b"{}")],
        );
        check_reason(&leaf_bs, LeafOverride::Model);
        assert!(packs_override_leaves(&[leaf_bs]));

        // 4. Leaf parent model override (`models/block/leaves.json`) disables leaf culling.
        let leaf_model = write_pack_dir(
            "leaf_model",
            mcmeta,
            &[("assets/minecraft/models/block/leaves.json", b"{}")],
        );
        assert!(packs_override_leaves(std::slice::from_ref(&leaf_model)));

        // 5. Vanilla sprites and their metadata leave the leaf model intact.
        let leaf_tex = write_pack_dir(
            "leaf_tex",
            mcmeta,
            &[
                ("assets/minecraft/textures/block/cherry_leaves.png", b"x"),
                (
                    "assets/minecraft/textures/block/oak_leaves.png.mcmeta",
                    b"{}",
                ),
            ],
        );
        let zip = write_zip(
            "textures.zip",
            mcmeta,
            &[(
                "assets/minecraft/textures/block/red_poplar_leaves.png",
                b"x",
            )],
        );
        let mut stack = vec![bamboo, leaf_tex, server_pack(1, &zip).unwrap()];
        assert!(!packs_override_leaves(&stack));
        stack.push(leaf_model);
        assert!(packs_override_leaves(&stack));

        let custom = write_pack_dir(
            "custom",
            mcmeta,
            &[(
                "assets/example/textures/block/bamboo_large_leaves.png",
                b"x",
            )],
        );
        check_reason(&custom, LeafOverride::Texture);
        assert!(packs_override_leaves(&[custom]));

        // 6. CTM rule targeting leaves (matchBlocks, matchTiles, and implicit filename) disables leaf culling.
        let ctm_blocks = write_pack_dir(
            "ctm_blocks",
            mcmeta,
            &[(
                "assets/minecraft/optifine/ctm/leaves/rule.properties",
                b"matchBlocks=minecraft:spruce_leaves:persistent=false\nmethod=fixed\ntiles=0\n",
            )],
        );
        check_reason(&ctm_blocks, LeafOverride::ConnectedTextures);
        assert!(packs_override_leaves(&[ctm_blocks]));

        let ctm_tiles = write_pack_dir(
            "ctm_tiles",
            mcmeta,
            &[(
                "assets/minecraft/mcpatcher/ctm/custom/rule.properties",
                b"matchTiles=birch_leaves\nmethod=random\ntiles=0\n",
            )],
        );
        assert!(packs_override_leaves(&[ctm_tiles]));

        let ctm_implicit = write_pack_dir(
            "ctm_implicit",
            mcmeta,
            &[(
                "assets/minecraft/optifine/ctm/oak_leaves.properties",
                b"method=fixed\ntiles=0\n",
            )],
        );
        assert!(packs_override_leaves(&[ctm_implicit]));

        // 7. pack.mcmeta filter blocking leaf assets disables leaf culling; non-leaf filter does not.
        let leaf_filter = write_pack_dir(
            "leaf_filter",
            br#"{"pack":{"description":"f","pack_format":97},"filter":{"block":[{"namespace":"minecraft","path":"textures/block/oak_leaves\\.png"}]}}"#,
            &[],
        );
        check_reason(&leaf_filter, LeafOverride::Filter);
        assert!(packs_override_leaves(&[leaf_filter]));

        for (name, path) in [
            ("red", "textures/block/red_poplar_leaves\\.png"),
            ("orange", "models/block/orange_poplar_leaves\\.json"),
            ("yellow", "blockstates/yellow_poplar_leaves\\.json"),
            ("meta", "textures/block/oak_leaves\\.png\\.mcmeta"),
        ] {
            let meta = serde_json::json!({
                "pack": {"description":"f","pack_format":97},
                "filter": {"block":[{"namespace":"minecraft","path":path}]}
            });
            let pack = write_pack_dir(name, meta.to_string().as_bytes(), &[]);
            assert!(packs_override_leaves(&[pack]), "{name}");
        }

        let grass_filter = write_pack_dir(
            "grass_filter",
            br#"{"pack":{"description":"f","pack_format":97},"filter":{"block":[{"namespace":"minecraft","path":"textures/block/grass_block_top\\.png"}]}}"#,
            &[],
        );
        assert!(!packs_override_leaves(&[grass_filter]));

        // 8. Server pack overriding leaves disables leaf culling; removing it restores it.
        let leaf_zip_path = write_zip(
            "server_leaves.zip",
            mcmeta,
            &[("assets/minecraft/models/block/oak_leaves.json", b"{}")],
        );
        let leaf_server = server_pack(2, &leaf_zip_path).unwrap();
        assert!(packs_override_leaves(&[grass_pack.clone(), leaf_server]));
        assert!(!packs_override_leaves(std::slice::from_ref(&grass_pack)));

        // 9. Unlistable / missing pack fails safe to `true`.
        let mut missing_dir = grass_pack.clone();
        missing_dir.source = Source::Dir(base.join("does_not_exist"));
        assert!(packs_override_leaves(&[missing_dir]));

        let mut corrupt_zip = grass_pack;
        let bad_zip = base.join("corrupt.zip");
        fs::write(&bad_zip, b"not a zip").unwrap();
        corrupt_zip.source = Source::Zip(bad_zip);
        assert!(packs_override_leaves(&[corrupt_zip]));

        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn combined_resolution_agrees_with_separate_leaf_and_resource_queries() {
        use crate::packs::resources;

        let base =
            std::env::temp_dir().join(format!("horizon-combined-packs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let vanilla = base.join("vanilla");
        fs::create_dir_all(&vanilla).unwrap();
        let packs_dir = base.join("packs");
        fs::create_dir_all(&packs_dir).unwrap();
        let mcmeta = br#"{"pack":{"description":"test","pack_format":97}}"#;
        let write_pack = |name: &str, files: &[(&str, &[u8])]| -> Pack {
            let dir = packs_dir.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("pack.mcmeta"), mcmeta).unwrap();
            for (rel, data) in files {
                let path = dir.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, data).unwrap();
            }
            discover(&vanilla, &packs_dir)
                .into_iter()
                .find(|p| p.id == format!("file/{name}"))
                .unwrap()
        };
        let grass = write_pack(
            "grass",
            &[("assets/minecraft/textures/block/grass_block_top.png", b"g")],
        );
        let leaves = write_pack(
            "leaves",
            &[("assets/minecraft/blockstates/oak_leaves.json", b"{}")],
        );
        for packs in [
            vec![grass.clone()],
            vec![leaves.clone()],
            vec![grass, leaves],
        ] {
            let base_source = ResourceSource::directory(vanilla.clone());
            let expected_source = resources(base_source.clone(), &packs).unwrap();
            let expected_leaves = packs_override_leaves(&packs);
            let (source, overrides_leaves) =
                resources_with_leaf_overrides(base_source, &packs).unwrap();
            assert_eq!(source.list(""), expected_source.list(""));
            assert_eq!(overrides_leaves.blocked(), expected_leaves);
        }
        let _ = fs::remove_dir_all(base);
    }
}
