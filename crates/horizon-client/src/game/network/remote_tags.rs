//! The server's tags on this client (`ClientPacketListener.handleUpdateTags`, and configuration's
//! `RegistryDataCollector`): what native mods read of them, and their notice. The client's own
//! rules keep playing with its tag files.
use super::Game;
use horizon_client::items::{Items, TagRegistry};
use horizon_protocol::{item::Names, packets::configuration::UpdateTags, registry::SyncedNames};
use std::sync::Arc;

/// The registries whose tags the tag helpers read.
const READ_REGISTRIES: [(&str, TagRegistry); 3] = [
    ("minecraft:block", TagRegistry::Block),
    ("minecraft:item", TagRegistry::Item),
    ("minecraft:fluid", TagRegistry::Fluid),
];

impl Game<'_> {
    /// The item table the anvil preview reads. A remote guest's gameplay
    /// table already carries its server's tags (`server_items`), and a
    /// local world reads its own; the integrated owner keeps the prepared
    /// table, so overlay the item tags its server actually sent (an
    /// authoritative empty registry included) or the preview keeps showing
    /// the pre-`/reload` result the server then rejects (#25930).
    pub(super) fn anvil_preview_items(&self) -> std::borrow::Cow<'_, Items> {
        let Some(r) = self.remote.as_ref().filter(|_| self.integrated.is_some()) else {
            return std::borrow::Cow::Borrowed(self.items());
        };
        let Some(tags) = r.registries.tags.get("minecraft:item") else {
            return std::borrow::Cow::Borrowed(self.items());
        };
        let ids = r.builtin.get("minecraft:item");
        let resolved = tags
            .iter()
            .map(|(name, members)| {
                let members = members
                    .iter()
                    .filter_map(|&id| {
                        ids.and_then(|ids| ids.name(id))
                            .or_else(|| r.registries.name("minecraft:item", id))
                    })
                    .map(str::to_owned)
                    .collect();
                (name.clone(), members)
            })
            .collect();
        std::borrow::Cow::Owned(self.items().with_tags(None, Some(resolved), None, None))
    }

    /// `ClientPacketListener.handleUpdateTags` in play. An open anvil keeps
    /// its result and cost until an input or its name changes, as on the server.
    pub(super) fn remote_update_tags(&mut self, tags: &UpdateTags) {
        if let Some(r) = self.remote.as_mut() {
            Arc::make_mut(&mut r.registries).add_tags(tags);
        }
        if let Some(r) = self.remote.as_ref() {
            let items = self.server_items(&r.registries);
            if tags
                .registries
                .iter()
                .any(|r| r.registry == "minecraft:banner_pattern")
            {
                let banners = self.stations().banners.synced(&r.registries).map(Arc::new);
                if let Some(r) = self.remote.as_mut() {
                    r.banners = banners;
                }
            }
            if tags
                .registries
                .iter()
                .any(|r| r.registry == "minecraft:painting_variant")
                && let Some(r) = self.remote.as_ref()
            {
                let painting_variants = super::paintings::PaintingVariants::from_synced(
                    &r.registries,
                    &self.painting_variants,
                );
                if let Some(r) = self.remote.as_mut() {
                    r.painting_variants = painting_variants;
                }
            }
            if tags
                .registries
                .iter()
                .any(|r| r.registry == "minecraft:enchantment")
                && let Some(r) = self.remote.as_ref()
            {
                match self.synced_enchantments(&r.registries) {
                    Ok(enchantments) => {
                        if let Some(r) = self.remote.as_mut() {
                            r.enchantments = enchantments;
                        }
                    }
                    Err(why) => {
                        log::warn!("enchantment registry tags update failed: {why}");
                    }
                }
            }
            self.set_server_items(items);
        }
        self.refresh_server_stonecutting();
        self.invalidate_tagged_shader_ids();
        self.refresh_infiniburn();
        self.install_remote_tags();
    }

    /// Make the server's tags what native mods read, then tell them. Snapshot client
    /// enchant answers only after the tags, rebound parts and tag listeners are published.
    pub(super) fn install_remote_tags(&mut self) {
        if mod_api::__private::mods().is_empty() {
            self.resolve_enchantment_answers();
            self.resolve_enchant_particles();
            return;
        }
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        if r.registries.tags.is_empty() {
            r.tags = None;
            r.has_item_tags = false;
            self.refresh_recipe_property_context();
            self.resolve_enchantment_answers();
            self.resolve_enchant_particles();
            return;
        }
        let names = SyncedNames {
            builtin: &r.builtin,
            dynamic: &r.registries,
        };
        let mut items = Items::empty();
        for (key, registry) in READ_REGISTRIES {
            let Some(tags) = r.registries.tags.get(key) else {
                continue;
            };
            let members = |ids: &[i32]| ids.iter().filter_map(|&id| names.name(key, id)).collect();
            let tags = tags.iter().map(|(tag, ids)| (tag.clone(), members(ids)));
            items.set_tags(registry, tags.collect());
        }
        items.entity_type_tags_available = r.registries.tags.contains_key("minecraft:entity_type");
        items.block_entity_type_tags_available = r
            .registries
            .tags
            .contains_key("minecraft:block_entity_type");
        for (key, target, order) in [
            (
                "minecraft:entity_type",
                &mut items.entity_type_tags,
                &mut items.entity_type_tag_order,
            ),
            (
                "minecraft:block_entity_type",
                &mut items.block_entity_type_tags,
                &mut items.block_entity_type_tag_order,
            ),
        ] {
            let Some(tags) = r.registries.tags.get(key) else {
                continue;
            };
            let mut ordered = std::collections::HashMap::new();
            for (tag, ids) in tags {
                let members: Vec<String> =
                    ids.iter().filter_map(|&id| names.name(key, id)).collect();
                ordered.insert(tag.clone(), members);
            }
            *target = Arc::new(
                ordered
                    .iter()
                    .map(|(tag, members)| (tag.clone(), members.iter().cloned().collect()))
                    .collect(),
            );
            *order = ordered;
        }
        if let Some(entries) = r.registries.registries.get("minecraft:damage_type") {
            let ids = entries.iter().map(|(name, _)| name.clone()).collect();
            let damage_tags = r
                .registries
                .tags
                .get("minecraft:damage_type")
                .map(|tags| {
                    tags.iter()
                        .map(|(tag, ids)| {
                            let members = ids
                                .iter()
                                .filter_map(|&id| names.name("minecraft:damage_type", id))
                                .collect();
                            (tag.clone(), members)
                        })
                        .collect()
                })
                .unwrap_or_default();
            items.bind_damage_registry(ids, damage_tags);
        }
        super::class_tags::install(&mut items, self.res.facts());
        // Rebuild scoped parts against the received tags before refreshing state-only facts.
        let mut part_items = self.items().clone();
        part_items.block_tags = items.block_tags.clone();
        part_items.item_tags = items.item_tags.clone();
        let parts = match self.prepare_parts(&part_items) {
            Ok(parts) => parts,
            Err(error) => {
                log::warn!("Horizon: client tag parts refused: {error}");
                return;
            }
        };
        self.install_parts(parts);
        if let Some(r) = self.remote.as_mut() {
            r.has_item_tags = items.has_tag_registry(TagRegistry::Item);
            r.tags = Some(items);
        }
        self.refresh_recipe_property_context();
        self.announce_data_bound(mod_api::TagsUpdateCause::ClientPacketReceived {
            integrated_server: self.integrated.is_some(),
        });
        self.resolve_enchantment_answers();
        self.resolve_enchant_particles();
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_protocol::packets::{
        configuration::{RegistryTags, TagEntry, UpdateTags},
        play::{self, Clientbound as C},
    };
    use horizon_protocol::registry::Builtin;
    use mod_api::{Hooks, HostSide, Identifier, ModEntry, TagsUpdateCause, TagsUpdatedEvent};
    use mod_platform::__private::part_tests::block_key;
    use std::sync::{Arc, Mutex};

    /// What a listener read of the tags during its notice.
    #[derive(Debug, PartialEq)]
    struct Seen {
        cause: TagsUpdateCause,
        items: Option<Vec<String>>,
        fluids: Option<usize>,
        stone_in_block_tag: Option<bool>,
        dirt_in_block_tag: Option<bool>,
        stick_in_item_tag: Option<bool>,
        lava_in_fluid_tag: Option<bool>,
        entity_type_tags: Option<Vec<String>>,
        block_entity_type_tags: Option<Vec<String>>,
    }

    struct Probe(Arc<Mutex<Vec<Seen>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn tags_updated(&self, host: HostSide<'_>, event: &mut TagsUpdatedEvent) {
            let HostSide::Client(host) = host else {
                panic!("the server's tags are a client's to apply");
            };
            let host: &dyn mod_api::Host = &*host;
            let tags = host.tags();
            let key = |tag| tags.key(&Identifier::parse(tag).unwrap()).unwrap();
            let stick = host.item_key(&Identifier::parse("minecraft:stick").unwrap());
            let items = tags.items(key("test:items"));
            let listed = |keys: Option<Vec<mod_api::TagKey>>| {
                keys.map(|keys| {
                    keys.into_iter()
                        .map(|key| tags.name(key).unwrap().to_string())
                        .collect()
                })
            };
            self.0.lock().unwrap().push(Seen {
                cause: event.cause,
                items: items.map(|keys| keys.into_iter().map(|key| key.id(host)).collect()),
                fluids: tags.fluids(key("test:fluids")).map(|keys| keys.len()),
                stone_in_block_tag: host.block_in_tag(block_key("minecraft:stone"), "test:blocks"),
                dirt_in_block_tag: host.block_in_tag(block_key("minecraft:dirt"), "test:blocks"),
                stick_in_item_tag: tags.is_in_tag(stick.unwrap(), key("test:items")),
                lava_in_fluid_tag: host.fluid_in_tag("minecraft:lava", "test:fluids"),
                entity_type_tags: listed(tags.entity_type_tags("minecraft:zombie")),
                block_entity_type_tags: listed(tags.block_entity_type_tags("minecraft:furnace")),
            });
        }
    }

    fn update(builtin: &Builtin, tags: &[(&str, &str, &[&str])]) -> UpdateTags {
        let id = |registry: &str, name: &str| builtin.get(registry).unwrap().id(name).unwrap();
        UpdateTags {
            registries: tags
                .iter()
                .map(|(registry, tag, members)| RegistryTags {
                    registry: (*registry).into(),
                    tags: vec![TagEntry {
                        name: (*tag).into(),
                        ids: members.iter().map(|name| id(registry, name)).collect(),
                    }],
                })
                .collect(),
        }
    }

    fn login() -> C {
        C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        })
    }

    fn names(names: &[&str]) -> Option<Vec<String>> {
        Some(names.iter().map(|name| (*name).to_owned()).collect())
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_notice_reads_each_applied_set_of_server_tags() {
        use mod_api::{BlockTagLookup, FluidTagLookup, ItemTagLookup, Tags};
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("tags_probe", Box::new(Probe(seen.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(pipe, "Steve").unwrap();
                let builtin = game.remote.as_ref().unwrap().builtin.clone();

                // Configuration's tags wait for the login, which binds the client's blocks.
                let registries = &mut game.remote.as_mut().unwrap().registries;
                Arc::make_mut(registries).add_tags(&update(
                    &builtin,
                    &[
                        (
                            "minecraft:block",
                            "test:blocks",
                            &["minecraft:stone", "minecraft:dirt"],
                        ),
                        ("minecraft:item", "test:items", &["minecraft:stick"]),
                        ("minecraft:fluid", "test:fluids", &["minecraft:lava"]),
                        (
                            "minecraft:entity_type",
                            "test:undead",
                            &["minecraft:zombie"],
                        ),
                        (
                            "minecraft:block_entity_type",
                            "test:machines",
                            &["minecraft:furnace"],
                        ),
                    ],
                ));
                assert!(seen.lock().unwrap().is_empty());
                assert!(game.native_tag_items().is_none());
                let key = |name| Tags::key(game, &Identifier::parse(name).unwrap()).unwrap();
                let items = key("test:items");
                let blocks = key("test:blocks");
                let fluids = key("test:fluids");
                let empty = key("test:empty");
                assert_eq!(game.lookup_items(items), ItemTagLookup::Unavailable);
                assert_eq!(game.lookup_blocks(blocks), BlockTagLookup::Unavailable);
                assert_eq!(
                    game.block_tables().lookup_blocks(blocks),
                    BlockTagLookup::Unavailable
                );
                assert_eq!(game.lookup_fluids(fluids), FluidTagLookup::Unavailable);

                game.handle_packet(login()).unwrap();
                assert_eq!(
                    game.lookup_items(items),
                    ItemTagLookup::Members(vec![
                        mod_api::__private::item_key("minecraft:stick").unwrap()
                    ])
                );
                let dirt = mod_api::__private::block_key("minecraft:dirt").unwrap();
                assert_eq!(
                    game.lookup_blocks(blocks),
                    BlockTagLookup::Members(vec![block_key("minecraft:stone"), dirt])
                );
                assert_eq!(game.lookup_items(empty), ItemTagLookup::Missing);
                // The parser answers only in a world, which the client is in once it has a player.
                game.player = Some(
                    crate::game::PlayerMotion::new(
                        game.motion,
                        horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    )
                    .unwrap(),
                );
                let coolant = game
                    .recipe_fluid_ingredient(r##""#test:fluids""##)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    coolant.fluids(),
                    [mod_api::__private::fluid_key("minecraft:lava").unwrap()]
                );
                let received = TagsUpdateCause::ClientPacketReceived {
                    integrated_server: false,
                };
                assert_eq!(
                    *seen.lock().unwrap(),
                    [Seen {
                        cause: received,
                        items: names(&["minecraft:stick"]),
                        fluids: Some(1),
                        stone_in_block_tag: Some(true),
                        dirt_in_block_tag: Some(true),
                        stick_in_item_tag: Some(true),
                        lava_in_fluid_tag: Some(true),
                        entity_type_tags: names(&["test:undead"]),
                        block_entity_type_tags: names(&["test:machines"]),
                    }]
                );

                // An update in play replaces the registries it names and keeps the others.
                let mut packet = update(
                    &builtin,
                    &[
                        ("minecraft:block", "test:blocks", &["minecraft:dirt"]),
                        ("minecraft:item", "test:other", &["minecraft:stick"]),
                    ],
                );
                packet.registries[1].tags.push(TagEntry {
                    name: "test:empty".into(),
                    ids: vec![],
                });
                game.handle_packet(C::UpdateTags(packet)).unwrap();
                assert_eq!(game.lookup_items(items), ItemTagLookup::Missing);
                assert_eq!(game.lookup_items(empty), ItemTagLookup::Members(vec![]));
                assert_eq!(
                    game.lookup_blocks(blocks),
                    BlockTagLookup::Members(vec![dirt])
                );
                assert_eq!(
                    game.block_tables().lookup_blocks(blocks),
                    BlockTagLookup::Members(vec![dirt])
                );
                game.with_level(|_, level, _| {
                    let tags = mod_api::LevelHost::tags(level);
                    assert_eq!(tags.lookup_items(items), ItemTagLookup::Missing);
                    assert_eq!(tags.lookup_items(empty), ItemTagLookup::Members(vec![]));
                    assert_eq!(
                        tags.lookup_blocks(blocks),
                        BlockTagLookup::Members(vec![dirt])
                    );
                });
                assert_eq!(
                    game.lookup_fluids(fluids),
                    FluidTagLookup::Members(vec![
                        mod_api::__private::fluid_key("minecraft:lava").unwrap()
                    ])
                );
                let seen = seen.lock().unwrap();
                assert_eq!(seen.len(), 2);
                assert_eq!(
                    seen[1],
                    Seen {
                        cause: received,
                        items: Some(Vec::new()),
                        fluids: Some(1),
                        stone_in_block_tag: Some(false),
                        dirt_in_block_tag: Some(true),
                        stick_in_item_tag: Some(false),
                        lava_in_fluid_tag: Some(true),
                        entity_type_tags: names(&["test:undead"]),
                        block_entity_type_tags: names(&["test:machines"]),
                    }
                );
            });
        });
    }

    /// The integrated owner uses the mod tag view even though its gameplay
    /// item table is still the prepared one. A received item registry,
    /// including an empty one, replaces the previous membership before the notice.
    #[test]
    #[ignore = "daily"]
    fn integrated_enchantment_support_reads_the_received_item_tags() {
        use mod_api::__private::{ModPhase, PhaseOwner, current_phase};
        use mod_api::{ClientHost, ClientTickPreEvent, FluidTagLookup, ItemTagLookup, Tags};

        type Notice = (TagsUpdateCause, Option<Vec<String>>);
        type Facts = (bool, bool);
        struct EnchantmentProbe {
            notices: Arc<Mutex<Vec<Notice>>>,
            facts: Arc<Mutex<Vec<Facts>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for EnchantmentProbe {
            fn tags_updated(&self, host: HostSide<'_>, event: &mut TagsUpdatedEvent) {
                let HostSide::Client(host) = host else {
                    return;
                };
                assert_eq!(current_phase(), ModPhase::Reloading);
                let host: &dyn mod_api::Host = &*host;
                let tags = host.tags();
                let key = tags
                    .key(&Identifier::parse("minecraft:enchantable/sharp_weapon").unwrap())
                    .unwrap();
                let members = tags
                    .items(key)
                    .map(|keys| keys.into_iter().map(|key| key.id(host)).collect());
                self.notices.lock().unwrap().push((event.cause, members));
            }
            fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
                assert_eq!(current_phase(), ModPhase::World);
                let sword = host
                    .item_key(&Identifier::parse("minecraft:diamond_sword").unwrap())
                    .unwrap();
                let stick = host
                    .item_key(&Identifier::parse("minecraft:stick").unwrap())
                    .unwrap();
                self.facts.lock().unwrap().push((
                    host.enchantment_supports("minecraft:sharpness", sword),
                    host.enchantment_supports("minecraft:sharpness", stick),
                ));
            }
        }
        let notices = Arc::new(Mutex::new(Vec::new()));
        let facts = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "enchantment_tag_probe",
            Box::new(EnchantmentProbe {
                notices: notices.clone(),
                facts: facts.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(pipe, "EnchantmentTagTest").unwrap();
                game.handle_packet(login()).unwrap();
                // Model the owner window's attachment to its server, without
                // starting a second game; the real packet handler installs tags.
                let window = crate::game::integrated::serve_in_place(game);
                game.serving = None;
                game.integrated = Some(window);
                let builtin = game.remote.as_ref().unwrap().builtin.clone();
                notices.lock().unwrap().clear();
                // The fixture stops short of opening the world. Model the
                // active client phase that an actual tick uses, while each
                // tags_updated notice still enters its own Reloading scope.
                let _world = PhaseOwner::scope(ModPhase::World);
                game.mod_phase = PhaseOwner::new(ModPhase::World);
                game.native_client_tick_pre();
                let key = Tags::key(
                    game,
                    &Identifier::parse("minecraft:enchantable/sharp_weapon").unwrap(),
                )
                .unwrap();
                for (i, tags) in [
                    update(
                        &builtin,
                        &[("minecraft:block", "test:blocks", &["minecraft:stone"])],
                    ),
                    update(
                        &builtin,
                        &[(
                            "minecraft:item",
                            "minecraft:enchantable/sharp_weapon",
                            &["minecraft:stick"],
                        )],
                    ),
                    update(
                        &builtin,
                        &[("minecraft:item", "minecraft:enchantable/sharp_weapon", &[])],
                    ),
                    UpdateTags {
                        registries: vec![RegistryTags {
                            registry: "minecraft:item".into(),
                            tags: Vec::new(),
                        }],
                    },
                    update(
                        &builtin,
                        &[("minecraft:block", "test:blocks", &["minecraft:dirt"])],
                    ),
                    update(
                        &builtin,
                        &[("minecraft:item", "test:other", &["minecraft:stick"])],
                    ),
                    update(
                        &builtin,
                        &[(
                            "minecraft:item",
                            "minecraft:enchantable/sharp_weapon",
                            &["minecraft:diamond_sword"],
                        )],
                    ),
                    update(
                        &builtin,
                        &[(
                            "minecraft:item",
                            "minecraft:enchantable/sharp_weapon",
                            &["minecraft:stick"],
                        )],
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    game.handle_packet(C::UpdateTags(tags)).unwrap();
                    assert_eq!(current_phase(), ModPhase::World);
                    assert_eq!(notices.lock().unwrap().len(), i + 1);
                    assert_eq!(game.remote.as_ref().unwrap().has_item_tags, i != 0);
                    // An omitted registry is unavailable until first supplied. A bound empty
                    // tag and an explicitly empty registry have different lookup results.
                    match i {
                        0 => assert_eq!(game.lookup_items(key), ItemTagLookup::Unavailable),
                        2 => assert_eq!(game.lookup_items(key), ItemTagLookup::Members(vec![])),
                        3..=5 => assert_eq!(game.lookup_items(key), ItemTagLookup::Missing),
                        _ => {}
                    }
                    assert_eq!(game.lookup_fluids(key), FluidTagLookup::Unavailable);
                    game.native_client_tick_pre();
                }
                let cause = TagsUpdateCause::ClientPacketReceived {
                    integrated_server: true,
                };
                assert_eq!(
                    *notices.lock().unwrap(),
                    [
                        (cause, names(&[])),
                        (cause, names(&["minecraft:stick"])),
                        (cause, names(&[])),
                        (cause, names(&[])),
                        (cause, names(&[])),
                        (cause, names(&[])),
                        (cause, names(&["minecraft:diamond_sword"])),
                        (cause, names(&["minecraft:stick"])),
                    ],
                );
                // Enchantment support is a ClientSetup read, unavailable in
                // Reloading. Assert the real next tick's active-world query.
                assert_eq!(
                    *facts.lock().unwrap(),
                    [
                        (true, false), // prepared baseline, before any packet
                        (true, false), // block-only packet, no item registry
                        (false, true),
                        (false, false),
                        (false, false),
                        (false, false),
                        (false, false),
                        (true, false),
                        (false, true),
                    ],
                    "active integrated enchantment support after tag packets",
                );
                // This narrow mod query must not install a different gameplay table.
                assert!(game.server_items.is_none());
                let _ = game.integrated.take();
                let _ = game.remote.take();
                let sword = mod_api::__private::item_key("minecraft:diamond_sword").unwrap();
                let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
                assert!(game.enchantment_supports("minecraft:sharpness", sword));
                assert!(!game.enchantment_supports("minecraft:sharpness", stick));
                game.native_client_tick_pre();
                assert_eq!(facts.lock().unwrap().len(), 10);
                assert_eq!(facts.lock().unwrap().last(), Some(&(true, false)));
            });
        });
    }

    /// A classic pack with no block tags must still follow the server's item and entity
    /// registries, even when a packet only replaces one of them.
    #[test]
    #[ignore = "daily"]
    fn shader_ids_follow_item_and_entity_tag_packets() {
        use crate::game::native_entity_refs::tests::run_fresh_cases;
        use crate::game::native_hooks::particle_count_tests::frame_scene;

        let name = "game::remote_tags::tests::shader_ids_follow_item_and_entity_tag_packets";
        if run_fresh_cases(name, "HORIZON_SHADER_TAGS_CHILD", &["ids"]) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let shaders = dir.path().join("shaders");
        std::fs::create_dir(&shaders).unwrap();
        let write = |file: &str, body: &str| std::fs::write(shaders.join(file), body).unwrap();
        write("item.properties", "item.42=%swords\nitem.12=stick\n");
        write("entity.properties", "entity.43=%undead\nentity.13=pig\n");
        write(
            "final.vsh",
            "#version 120\nvoid main(){gl_Position=ftransform();}",
        );
        write(
            "final.fsh",
            "#version 120\nvoid main(){gl_FragColor=vec4(1.0);}",
        );
        with_client_game(|game| {
            let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(pipe, "ShaderTags").unwrap();
            game.handle_packet(login()).unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.level_load.finish();
            let builtin = remote.builtin.clone();
            game.settings.horizon.shader_pack = dir.path().to_string_lossy().into_owned();
            let _event_loop = frame_scene(game);
            game.selected = 0;
            game.inventory[0] = Some(horizon_client::items::ItemStack::new(
                "minecraft:diamond",
                1,
            ));
            let entity = |game: &crate::game::Game<'_>, name| {
                game.mark_entity(0, name);
                game.entity_spans.borrow().last().unwrap().id
            };
            let frame = std::time::Duration::from_secs_f64(1.0 / 60.0);
            game.render_and_flip(frame).unwrap();
            assert_eq!(game.rendered_item_id("minecraft:diamond_sword"), 42);
            assert_eq!(entity(game, "minecraft:zombie"), 43);

            game.handle_packet(C::UpdateTags(update(
                &builtin,
                &[
                    (
                        "minecraft:item",
                        "minecraft:swords",
                        &["minecraft:diamond", "minecraft:stick"],
                    ),
                    (
                        "minecraft:entity_type",
                        "minecraft:undead",
                        &["minecraft:cow", "minecraft:pig"],
                    ),
                ],
            )))
            .unwrap();
            assert_eq!(game.rendered_item_id("minecraft:diamond_sword"), 65535);
            assert_eq!(game.rendered_item_id("minecraft:diamond"), 42);
            assert_eq!(game.rendered_item_id("minecraft:stick"), 12);
            assert_eq!(entity(game, "minecraft:zombie"), 65535);
            assert_eq!(entity(game, "minecraft:cow"), 43);
            assert_eq!(entity(game, "minecraft:pig"), 13);
            let inputs = game.shader_pack_inputs(glam::DVec3::ZERO, 0.0, &Default::default());
            assert_eq!(inputs.held_items[0], 42);

            game.handle_packet(C::UpdateTags(UpdateTags {
                registries: vec![RegistryTags {
                    registry: "minecraft:entity_type".into(),
                    tags: Vec::new(),
                }],
            }))
            .unwrap();
            game.render_and_flip(frame).unwrap();
            assert_eq!(entity(game, "minecraft:cow"), 65535);
            assert_eq!(entity(game, "minecraft:zombie"), 65535);
            assert_eq!(game.rendered_item_id("minecraft:diamond"), 42);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn piglin_admiration_tracks_server_tags_and_equipment_without_item_use() {
        use horizon_client::mobs::{Mob, anim};
        use horizon_core::geometry::Vec3;
        use horizon_items::equipment::OFFHAND;

        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_client_game(|game| {
                let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(pipe, "PiglinTags").unwrap();
                game.handle_packet(login()).unwrap();
                let builtin = game.remote.as_ref().unwrap().builtin.clone();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:piglin")
                    .unwrap()
                    .clone();
                let mut mob = Mob::new(8, kind, Vec3::ZERO, 0.0);
                mob.extra.left_handed = false;
                mob.extra
                    .set_slot_id(OFFHAND, Some("minecraft:gold_ingot".into()));
                game.mobs.push(mob);
                let i = game.mobs.len() - 1;
                let arm = |mob: &Mob| {
                    let mut poses = anim::Poses::new(&mob.kind.model);
                    anim::setup(mob, &anim::state(mob, 0.0), &mut poses, &Default::default());
                    poses.get("left_arm")[3]
                };
                game.extract_remote_arm_poses();
                assert_eq!(arm(&game.mobs[i]), -0.9);

                // Replacing the tag changes an already equipped stack's pose.
                game.handle_packet(C::UpdateTags(update(
                    &builtin,
                    &[(
                        "minecraft:item",
                        "minecraft:piglin_loved",
                        &["minecraft:emerald"],
                    )],
                )))
                .unwrap();
                game.extract_remote_arm_poses();
                assert_eq!(arm(&game.mobs[i]), 0.0);
                game.mobs[i]
                    .extra
                    .set_slot_id(OFFHAND, Some("minecraft:emerald".into()));
                game.extract_remote_arm_poses();
                assert_eq!(arm(&game.mobs[i]), -0.9);
                game.mobs[i].extra.set_slot_stack(
                    OFFHAND,
                    Some(horizon_client::items::ItemStack::new(
                        "minecraft:emerald",
                        0,
                    )),
                );
                game.extract_remote_arm_poses();
                assert_eq!(arm(&game.mobs[i]), 0.0);
            });
        });
    }

    fn power_update(builtin: &Builtin, tags: &[(&str, &[&str])]) -> UpdateTags {
        let blocks = builtin.get("minecraft:block").unwrap();
        UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:block".into(),
                tags: tags
                    .iter()
                    .map(|(name, members)| TagEntry {
                        name: (*name).into(),
                        ids: members.iter().map(|id| blocks.id(id).unwrap()).collect(),
                    })
                    .collect(),
            }],
        }
    }

    #[test]
    #[ignore = "daily"]
    fn remote_tag_packets_rebuild_vanilla_enchant_providers_and_transmitters_without_mods() {
        use crate::game::enchant_power_beam_tests::{enchant_particles, place};
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_client_game(|game| {
                let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(pipe, "PowerTags").unwrap();
                game.handle_packet(login()).unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                place(game, [0, 0, 0], "minecraft:enchanting_table");
                place(game, [-2, 0, -1], "minecraft:bookshelf");
                let builtin = game.remote.as_ref().unwrap().builtin.clone();
                let mut send = |providers: &[&str], transmitters: &[&str]| {
                    game.handle_packet(C::UpdateTags(power_update(
                        &builtin,
                        &[
                            ("minecraft:enchantment_power_provider", providers),
                            ("minecraft:enchantment_power_transmitter", transmitters),
                        ],
                    )))
                    .unwrap();
                    enchant_particles(game)
                };
                assert!(send(&["minecraft:bookshelf"], &["minecraft:air"]) > 0);
                assert_eq!(send(&[], &["minecraft:air"]), 0, "provider tag removed");
                assert!(send(&["minecraft:bookshelf"], &["minecraft:air"]) > 0);
                assert_eq!(
                    send(&["minecraft:bookshelf"], &[]),
                    0,
                    "transmitter tag removed"
                );
                assert!(send(&["minecraft:bookshelf"], &["minecraft:air"]) > 0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn remote_enchant_snapshot_follows_tag_rebinding_and_tags_updated_callbacks() {
        use crate::game::enchant_power_beam_tests::{enchant_particles, place};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        static ENABLED: AtomicBool = AtomicBool::new(false);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static NOTICES: AtomicUsize = AtomicUsize::new(0);
        struct Provider;
        #[mod_api::horizon_part]
        impl mod_api::BlockPart for Provider {
            fn enchant_power_bonus(
                &self,
                host: &dyn mod_api::Host,
                event: &mut mod_api::EnchantPowerBonusEvent,
            ) {
                CALLS.fetch_add(1, Ordering::Relaxed);
                let received =
                    host.block_in_tag(event.state.block(), "power_test:providers") == Some(true);
                event.power = if received && ENABLED.load(Ordering::Relaxed) {
                    2.0
                } else {
                    0.0
                };
            }
        }
        struct PowerMod;
        #[mod_api::__subscriptions]
        impl Hooks for PowerMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                r.block_key("minecraft:glass");
                r.block_part_tag("power_test:providers", Provider);
            }
            fn tags_updated(&self, host: HostSide<'_>, _: &mut TagsUpdatedEvent) {
                let HostSide::Client(host) = host else { return };
                ENABLED.store(
                    host.block_in_tag(block_key("minecraft:glass"), "power_test:enabled")
                        == Some(true),
                    Ordering::Relaxed,
                );
                NOTICES.fetch_add(1, Ordering::Relaxed);
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new("power_test", Box::new(PowerMod))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        crate::entry::install_client_hooks();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(pipe, "PowerCallbacks").unwrap();
                game.handle_packet(login()).unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                place(game, [0, 0, 0], "minecraft:enchanting_table");
                place(game, [-2, 0, -1], "minecraft:glass");
                let builtin = game.remote.as_ref().unwrap().builtin.clone();
                let mut send = |attached: bool, enabled: bool| {
                    let calls = CALLS.load(Ordering::Relaxed);
                    let notices = NOTICES.load(Ordering::Relaxed);
                    game.handle_packet(C::UpdateTags(power_update(
                        &builtin,
                        &[
                            ("minecraft:enchantment_power_provider", &[]),
                            (
                                "minecraft:enchantment_power_transmitter",
                                &["minecraft:air"],
                            ),
                            (
                                "power_test:providers",
                                if attached { &["minecraft:glass"] } else { &[] },
                            ),
                            (
                                "power_test:enabled",
                                if enabled { &["minecraft:glass"] } else { &[] },
                            ),
                        ],
                    )))
                    .unwrap();
                    assert_eq!(NOTICES.load(Ordering::Relaxed), notices + 1);
                    assert_eq!(
                        CALLS.load(Ordering::Relaxed),
                        calls + usize::from(attached),
                        "one snapshot after publication, never before the callback"
                    );
                    let particles = enchant_particles(game);
                    assert_eq!(
                        CALLS.load(Ordering::Relaxed),
                        calls + usize::from(attached),
                        "particle frames must not query parts"
                    );
                    particles
                };
                assert!(
                    send(true, true) > 0,
                    "new tags visible to both callback and part"
                );
                assert_eq!(
                    send(true, false),
                    0,
                    "callback answer changed before snapshot"
                );
                assert!(send(true, true) > 0);
                assert_eq!(
                    send(false, true),
                    0,
                    "tag-bound part detached before snapshot"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_reads_the_damage_type_tags_its_server_sent() {
        type Snapshot = [Option<bool>; 4];
        fn read(tags: &dyn mod_api::Tags) -> Snapshot {
            let projectile = tags
                .key(&Identifier::parse("minecraft:is_projectile").unwrap())
                .unwrap();
            let missing = tags
                .key(&Identifier::parse("demo:missing").unwrap())
                .unwrap();
            [
                tags.damage_type_in_tag("minecraft:arrow", projectile),
                tags.damage_type_in_tag("minecraft:mob_attack", projectile),
                tags.damage_type_in_tag("minecraft:arrow", missing),
                tags.damage_type_in_tag("demo:unknown", projectile),
            ]
        }

        struct DamageProbe(Arc<Mutex<Vec<Snapshot>>>);
        #[mod_api::__subscriptions]
        impl Hooks for DamageProbe {
            fn tags_updated(&self, host: HostSide<'_>, _: &mut TagsUpdatedEvent) {
                let HostSide::Client(host) = host else {
                    return;
                };
                self.0.lock().unwrap().push(read(host.tags()));
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        mod_platform::testing::with_mods(
            vec![ModEntry::new(
                "remote_damage_tags",
                Box::new(DamageProbe(seen.clone())),
            )]
            .into(),
            || {
                with_client_game(|game| {
                    let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
                    game.connect_local(pipe, "DamageTagClient").unwrap();

                    // Before login / tags publication, client reads answer None.
                    assert_eq!(read(game), [None, None, None, None]);

                    {
                        let r = game.remote.as_mut().unwrap();
                        let regs = Arc::make_mut(&mut r.registries);
                        regs.registries.insert(
                            "minecraft:damage_type".into(),
                            vec![
                                ("minecraft:arrow".into(), None),
                                ("minecraft:mob_attack".into(), None),
                            ],
                        );
                        regs.add_tags(&UpdateTags {
                            registries: vec![RegistryTags {
                                registry: "minecraft:damage_type".into(),
                                tags: vec![TagEntry {
                                    name: "minecraft:is_projectile".into(),
                                    ids: vec![0],
                                }],
                            }],
                        });
                    }
                    game.handle_packet(login()).unwrap();

                    let at_join = [Some(true), Some(false), Some(false), None];
                    assert_eq!(read(game), at_join);
                    {
                        use mod_api::LevelHost;
                        let mut lent = horizon_client::health::LentLevel::take(&mut game.world);
                        let hooks = game.damage_hooks.client_side();
                        {
                            let hit = crate::game::native_hooks::HitLevel::new(
                                game.predicting_damage_level(&mut lent, &hooks),
                            );
                            assert_eq!(
                                read(hit.tags()),
                                at_join,
                                "the predicting hit host at join"
                            );
                        }
                        lent.give_back(&mut game.world);
                    }

                    game.handle_packet(C::UpdateTags(UpdateTags {
                        registries: vec![RegistryTags {
                            registry: "minecraft:damage_type".into(),
                            tags: vec![TagEntry {
                                name: "minecraft:is_projectile".into(),
                                ids: vec![1],
                            }],
                        }],
                    }))
                    .unwrap();

                    let after_update = [Some(false), Some(true), Some(false), None];
                    assert_eq!(read(game), after_update);
                    {
                        use mod_api::LevelHost;
                        let mut lent = horizon_client::health::LentLevel::take(&mut game.world);
                        let hooks = game.damage_hooks.client_side();
                        {
                            let hit = crate::game::native_hooks::HitLevel::new(
                                game.predicting_damage_level(&mut lent, &hooks),
                            );
                            assert_eq!(
                                read(hit.tags()),
                                after_update,
                                "the predicting hit host after UpdateTags"
                            );
                        }
                        lent.give_back(&mut game.world);
                    }
                    assert_eq!(*seen.lock().unwrap(), vec![at_join, after_update]);
                });
            },
        );
    }
}
