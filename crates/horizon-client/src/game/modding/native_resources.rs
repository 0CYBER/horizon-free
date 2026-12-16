//! Resource reads for native mods through the game's selected pack stacks.
use super::Game;
use horizon_assets::resource_source::{
    ResourceSource, read_resource_stack, read_winning_resource, stays_inside,
};
use mod_api::{Identifier, PackType};
use std::collections::BTreeSet;

impl Game<'_> {
    /// Top-level folder (`"assets"` or `"data"`) and the selected pack stack
    /// for `pack_type` in priority order, lowest pack first. `None` when this
    /// side has no stack for `pack_type`.
    fn resource_stack_sources(
        &self,
        pack_type: PackType,
    ) -> Option<(&'static str, Vec<&ResourceSource>)> {
        match pack_type {
            PackType::ClientResources => {
                // A server has no client resource stack to read; only a client
                // selects the asset packs this asks about.
                if !self.options.execution_role.is_client() {
                    return None;
                }
                Some(("assets", vec![&self.pack.source]))
            }
            PackType::ServerData => {
                // A client has no server data stack to read; only a logical
                // server owns the world's data packs.
                if !self.options.execution_role.is_logical_server() {
                    return None;
                }
                let mut base = Vec::new();
                if !self.cmds.vanilla_disabled {
                    base.push(&self.pack.data_source);
                }
                base.push(&self.pack.data_changes);
                // The built-in pack and the mods' content sit where the
                // built-in pack is selected among the world's packs.
                Some(("data", self.fns.selected_sources(base)))
            }
            _ => None,
        }
    }

    /// The winning bytes of `identifier` in `pack_type`'s stack. Client
    /// resources are already resolved into `PackResources::source` by
    /// `packs::resources` (filters and overrides included); server data is
    /// resolved here in vanilla's priority order: the selected world packs
    /// (later overrides earlier), with the game's own data (unless
    /// `minecraft:vanilla` is disabled) and the mods' content root at the
    /// built-in pack's place among them.
    pub(in crate::game) fn resource(
        &self,
        pack_type: PackType,
        identifier: &Identifier,
    ) -> Option<Vec<u8>> {
        let (top, sources) = self.resource_stack_sources(pack_type)?;
        let name = format!("{top}/{}/{}", identifier.namespace(), identifier.path());
        read_winning_resource(&sources, &name, mod_api::MAX_RESOURCE_BYTES)
    }

    /// Every selected pack's copy of `identifier` in `pack_type`'s stack,
    /// lowest priority pack first and the winning pack last, omitting copies
    /// that cannot be read or exceed `MAX_RESOURCE_BYTES`.
    pub(in crate::game) fn resource_stack(
        &self,
        pack_type: PackType,
        identifier: &Identifier,
    ) -> Vec<Vec<u8>> {
        let Some((top, sources)) = self.resource_stack_sources(pack_type) else {
            return Vec::new();
        };
        let name = format!("{top}/{}/{}", identifier.namespace(), identifier.path());
        read_resource_stack(&sources, &name, mod_api::MAX_RESOURCE_BYTES)
    }

    /// Every resource under `directory` in any namespace of `pack_type`'s stack
    /// whose path ends in `suffix`, deduplicated and sorted in [`Identifier`]
    /// order (path first, then namespace). `.mcmeta` metadata files and paths
    /// that are not valid identifiers are skipped.
    pub(in crate::game) fn list_resources(
        &self,
        pack_type: PackType,
        directory: &str,
        suffix: &str,
    ) -> Vec<Identifier> {
        if directory.starts_with('/') {
            return Vec::new();
        }
        let dir = directory.strip_suffix('/').unwrap_or(directory);
        if !dir.is_empty() && !stays_inside(dir) {
            return Vec::new();
        }
        let Some((top, sources)) = self.resource_stack_sources(pack_type) else {
            return Vec::new();
        };
        let top_prefix = format!("{top}/");
        let mut found = BTreeSet::new();
        for source in sources {
            let names = if dir.is_empty() {
                source.list(&top_prefix)
            } else {
                source.list_under(top, &[dir])
            };
            for name in names {
                let Some(rest) = name.strip_prefix(&top_prefix) else {
                    continue;
                };
                let Some((namespace, path)) = rest.split_once('/') else {
                    continue;
                };
                if namespace.is_empty()
                    || path.is_empty()
                    || path.ends_with(".mcmeta")
                    || !path.ends_with(suffix)
                {
                    continue;
                }
                if let Ok(id) = Identifier::from_parts(namespace, path) {
                    found.insert(id);
                }
            }
        }
        found.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: &str) -> Identifier {
        Identifier::parse(value).unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn server_resource_uses_the_higher_of_two_selected_world_packs() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            game.world_root = scratch.path().to_owned();
            for (name, bytes) in [("low", "low"), ("high", "high")] {
                let pack = game.world_root.join("datapacks").join(name);
                std::fs::create_dir_all(pack.join("data/demo/value")).unwrap();
                std::fs::write(
                    pack.join("pack.mcmeta"),
                    r#"{"pack":{"description":"test","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#,
                )
                .unwrap();
                std::fs::write(pack.join("data/demo/value/order.json"), bytes).unwrap();
            }
            // Extra files to exercise stack listing, ordering, dedup, filtering, and size caps.
            let low = game.world_root.join("datapacks/low");
            let high = game.world_root.join("datapacks/high");
            std::fs::create_dir_all(low.join("data/zeta/value")).unwrap();
            std::fs::create_dir_all(high.join("data/alpha/value")).unwrap();
            std::fs::write(low.join("data/demo/value/only_low.json"), "only-low").unwrap();
            std::fs::write(low.join("data/demo/value/order.json.mcmeta"), "{}").unwrap();
            std::fs::write(low.join("data/demo/value/ignored.txt"), "txt").unwrap();
            std::fs::write(low.join("data/demo/value/BadName.json"), "invalid").unwrap();
            std::fs::write(low.join("data/zeta/value/a.json"), "zeta").unwrap();
            std::fs::write(high.join("data/alpha/value/a.json"), "alpha").unwrap();
            std::fs::write(low.join("data/demo/value/capped.json"), "small-low").unwrap();
            std::fs::write(
                high.join("data/demo/value/capped.json"),
                vec![b'x'; mod_api::MAX_RESOURCE_BYTES as usize + 1],
            )
            .unwrap();

            game.build_registries();
            game.set_allow_commands(true);
            assert!(game.run_command("reload"));
            assert!(game.run_command("datapack disable \"file/high\""));
            assert!(game.run_command("datapack disable \"file/low\""));
            assert!(game.run_command("datapack enable \"file/low\" first"));
            assert!(game.run_command("datapack enable \"file/high\" last"));
            assert_eq!(
                game.resource(PackType::ServerData, &id("demo:value/order.json"))
                    .as_deref(),
                Some(b"high".as_slice())
            );
            assert_eq!(
                game.resource_stack(PackType::ServerData, &id("demo:value/order.json")),
                vec![b"low".to_vec(), b"high".to_vec()]
            );
            // Oversized winning copy: `resource` returns None, while `resource_stack` omits
            // only the oversized copy and ends with the lower pack's copy.
            assert!(
                game.resource(PackType::ServerData, &id("demo:value/capped.json"))
                    .is_none()
            );
            assert_eq!(
                game.resource_stack(PackType::ServerData, &id("demo:value/capped.json")),
                vec![b"small-low".to_vec()]
            );
            // Suffix listing deduplicates across packs, skips `.mcmeta` and invalid names,
            // and orders by Identifier (path first, then namespace).
            assert_eq!(
                game.list_resources(PackType::ServerData, "value", ".json"),
                vec![
                    id("alpha:value/a.json"),
                    id("zeta:value/a.json"),
                    id("demo:value/capped.json"),
                    id("demo:value/only_low.json"),
                    id("demo:value/order.json"),
                ]
            );
            assert!(
                game.list_resources(PackType::ServerData, "value", ".mcmeta")
                    .is_empty()
            );
            assert!(
                game.list_resources(PackType::ServerData, "../value", ".json")
                    .is_empty()
            );
            assert!(
                game.list_resources(PackType::ServerData, "/value", ".json")
                    .is_empty()
            );
            assert!(game.run_command("datapack disable \"file/low\""));
            assert!(game.run_command("datapack enable \"file/low\" last"));
            assert_eq!(
                game.resource(PackType::ServerData, &id("demo:value/order.json"))
                    .as_deref(),
                Some(b"low".as_slice())
            );
            assert_eq!(
                game.resource_stack(PackType::ServerData, &id("demo:value/order.json")),
                vec![b"high".to_vec(), b"low".to_vec()]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn server_data_reads_vanilla_files_and_refuses_missing_ones() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let bytes = game
                .resource(
                    PackType::ServerData,
                    &id("minecraft:enchantment/sharpness.json"),
                )
                .expect("the game's own data pack holds sharpness");
            assert!(bytes.starts_with(b"{"));
            assert!(
                game.resource(
                    PackType::ServerData,
                    &id("minecraft:enchantment/not_a_real_enchantment.json")
                )
                .is_none()
            );
            // A server has no selected client asset stack to read.
            assert!(
                game.resource(
                    PackType::ClientResources,
                    &id("minecraft:models/block/stone.json")
                )
                .is_none()
            );
            assert!(
                game.resource_stack(
                    PackType::ClientResources,
                    &id("minecraft:models/block/stone.json")
                )
                .is_empty()
            );
            assert!(
                game.list_resources(PackType::ClientResources, "models/block", ".json")
                    .is_empty()
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn server_data_reads_mod_content_and_lets_it_override_the_game() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        use std::collections::BTreeMap;
        super::super::native_entity_refs::tests::with_game(|game| {
            let vanilla = game
                .resource(
                    PackType::ServerData,
                    &id("minecraft:enchantment/sharpness.json"),
                )
                .expect("the game's own data pack holds sharpness");
            game.pack.data_changes = ResourceSource::indexed(BTreeMap::from([
                (
                    "data/demo/machines/furnace.json".to_owned(),
                    Resource::bytes(b"{\"mod\":true}".to_vec()),
                ),
                (
                    "data/minecraft/enchantment/sharpness.json".to_owned(),
                    Resource::bytes(b"{\"pack\":true}".to_vec()),
                ),
            ]));
            // A mod's own data file resolves through its content layer.
            assert_eq!(
                game.resource(PackType::ServerData, &id("demo:machines/furnace.json"))
                    .as_deref(),
                Some(&b"{\"mod\":true}"[..])
            );
            // A later layer in the stack overrides the game's own data.
            assert_eq!(
                game.resource(
                    PackType::ServerData,
                    &id("minecraft:enchantment/sharpness.json")
                )
                .as_deref(),
                Some(&b"{\"pack\":true}"[..])
            );
            assert_ne!(vanilla, b"{\"pack\":true}");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_assets_read_the_winning_pack_file() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        use std::collections::BTreeMap;
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let bytes = game
                .resource(
                    PackType::ClientResources,
                    &id("minecraft:models/block/stone.json"),
                )
                .expect("the vanilla asset pack holds stone's model");
            assert!(bytes.starts_with(b"{"));
            assert!(
                game.resource(
                    PackType::ClientResources,
                    &id("minecraft:models/block/not_a_real_model.json")
                )
                .is_none()
            );
            // A client has no server data stack to read.
            assert!(
                game.resource(
                    PackType::ServerData,
                    &id("minecraft:enchantment/sharpness.json")
                )
                .is_none()
            );
            assert!(
                game.resource_stack(
                    PackType::ServerData,
                    &id("minecraft:enchantment/sharpness.json")
                )
                .is_empty()
            );
            assert!(
                game.list_resources(PackType::ServerData, "enchantment", ".json")
                    .is_empty()
            );
            // Layered client source returns underlay + shadowed + winning pack copies in order
            // and lists matching resources across namespaces.
            let base = game.pack.source.clone();
            let low = ResourceSource::indexed(BTreeMap::from([(
                "assets/minecraft/models/block/stone.json".to_owned(),
                Resource::bytes(b"{\"pack\":\"low\"}".to_vec()),
            )]));
            let high = ResourceSource::indexed(BTreeMap::from([(
                "assets/minecraft/models/block/stone.json".to_owned(),
                Resource::bytes(b"{\"pack\":\"high\"}".to_vec()),
            )]));
            let mut files: BTreeMap<_, _> = base
                .list("")
                .into_iter()
                .map(|name| (name.clone(), Resource::file(base.clone(), name)))
                .collect();
            files.insert(
                "assets/minecraft/models/block/stone.json".to_owned(),
                Resource::file(high, "assets/minecraft/models/block/stone.json".to_owned()),
            );
            files.insert(
                "assets/demo/custom/item.json".to_owned(),
                Resource::bytes(b"{}".to_vec()),
            );
            let shadowed = BTreeMap::from([(
                "assets/minecraft/models/block/stone.json".to_owned(),
                vec![Resource::file(
                    low,
                    "assets/minecraft/models/block/stone.json".to_owned(),
                )],
            )]);
            game.pack.source = ResourceSource::layered_stack(files, shadowed, base);
            assert_eq!(
                game.resource_stack(
                    PackType::ClientResources,
                    &id("minecraft:models/block/stone.json")
                ),
                vec![
                    bytes,
                    b"{\"pack\":\"low\"}".to_vec(),
                    b"{\"pack\":\"high\"}".to_vec(),
                ]
            );
            assert_eq!(
                game.list_resources(PackType::ClientResources, "custom", ".json"),
                vec![id("demo:custom/item.json")]
            );
        });
    }
}
