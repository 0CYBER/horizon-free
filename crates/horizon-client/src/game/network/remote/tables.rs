//! Server gameplay item tags. Typed mod tag notices remain in remote_tags.
use super::super::Game;
use horizon_client::items::Items;
use horizon_protocol::registry::Dynamic;
use std::{collections::HashMap, sync::Arc};
impl Game<'_> {
    /// The game's items with the server's block, item, entity type and block
    /// entity type tags, by name: what a remote client's gameplay reads
    /// (`world_items!`), the redirectable tag included. The window's own server
    /// thread plays with the world's tables instead.
    pub(in crate::game) fn server_items(&self, registries: &Dynamic) -> Option<Arc<Items>> {
        let r = self.remote.as_ref().filter(|_| self.integrated.is_none())?;
        let names = |registry: &str| -> Option<HashMap<String, Vec<String>>> {
            let ids = r.builtin.get(registry)?;
            let tags = registries
                .tags
                .get(registry)?
                .iter()
                .map(|(name, members)| {
                    // A synced custom item has no builtin entry: its name
                    // comes from the dynamic registry, or the tag loses it
                    // and every positional list built from the tag shifts
                    // (#21924).
                    let members = members
                        .iter()
                        .filter_map(|&id| ids.name(id).or_else(|| registries.name(registry, id)));
                    (name.clone(), members.map(str::to_owned).collect())
                });
            Some(tags.collect())
        };
        let (blocks, items, entities, block_entities) = (
            names("minecraft:block"),
            names("minecraft:item"),
            names("minecraft:entity_type"),
            names("minecraft:block_entity_type"),
        );
        let instruments: Vec<(&str, horizon_client::items::Instrument)> = registries
            .registries
            .get("minecraft:instrument")
            .into_iter()
            .flatten()
            .filter_map(|(name, data)| {
                let json = horizon_client::scoreboard::tag_to_json(data.as_ref()?);
                Some((
                    name.as_str(),
                    horizon_client::items::parse_instrument(&json),
                ))
            })
            .collect();
        let instrument_tags: Option<HashMap<String, Vec<String>>> = registries
            .registries
            .get("minecraft:instrument")
            .and_then(|entries| {
                let tags = registries.tags.get("minecraft:instrument")?;
                Some(
                    tags.iter()
                        .map(|(name, members)| {
                            let members = members
                                .iter()
                                .filter_map(|&id| entries.get(id as usize).map(|(n, _)| n.clone()))
                                .collect();
                            (name.clone(), members)
                        })
                        .collect(),
                )
            });
        if blocks.is_none()
            && items.is_none()
            && entities.is_none()
            && block_entities.is_none()
            && instruments.is_empty()
            && instrument_tags.is_none()
        {
            return None;
        }
        let mut table = self
            .res
            .items()
            .with_tags(blocks, items, entities, block_entities);
        for (name, instrument) in instruments {
            table.instruments.insert(name.to_owned(), instrument);
        }
        if let Some(tags) = instrument_tags {
            table.instrument_tag_order = tags;
        }
        Some(Arc::new(table))
    }
}
#[cfg(test)]
mod tests {
    use super::super::super::{
        Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
    };
    use horizon_protocol::{
        connection::Pipe,
        packets::configuration::{RegistryTags, TagEntry, UpdateTags},
    };
    use std::collections::HashSet;

    fn client<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!("no menu handoff"),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let res = resources.insert(loaded.resources);
        let mut game = Game::new(
            res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "TagTest").unwrap();
        game
    }

    /// A server whose data pack makes stone climbable and sticks planks: the
    /// client reads its tags, not the game's own (#7843).
    #[test]
    #[ignore = "daily"]
    fn a_servers_block_and_item_tags_replace_the_games() {
        let mut resources = None;
        let mut game = client(&mut resources);
        assert!(!game.items().block_tags["minecraft:climbable"].contains("minecraft:stone"));
        let builtin = game.remote.as_ref().unwrap().builtin.clone();
        let id = |registry: &str, name: &str| builtin.get(registry).unwrap().id(name).unwrap();
        let tag = |registry: &str, name: &str, members: &[&str]| RegistryTags {
            registry: registry.into(),
            tags: vec![TagEntry {
                name: name.into(),
                ids: members.iter().map(|m| id(registry, m)).collect(),
            }],
        };
        game.remote_update_tags(&UpdateTags {
            registries: vec![
                tag(
                    "minecraft:block",
                    "minecraft:climbable",
                    &["minecraft:ladder", "minecraft:stone"],
                ),
                tag(
                    "minecraft:item",
                    "minecraft:planks",
                    &["minecraft:stick", "minecraft:oak_planks"],
                ),
                // The server's pack puts arrows in the redirectable tag and
                // leaves the wind charge out.
                tag(
                    "minecraft:entity_type",
                    "minecraft:redirectable_projectile",
                    &["minecraft:arrow", "minecraft:fireball"],
                ),
            ],
        });

        let items = game.items();
        let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<HashSet<_>>();
        assert_eq!(
            items.block_tags["minecraft:climbable"],
            set(&["minecraft:ladder", "minecraft:stone"])
        );
        // The server's tags replace the game's: a tag it didn't send is gone.
        assert!(!items.block_tags.contains_key("minecraft:fences"));
        assert_eq!(
            items.item_tag_order["minecraft:planks"],
            ["minecraft:stick", "minecraft:oak_planks"]
        );
        assert!(items.item_tags["minecraft:planks"].contains("minecraft:stick"));
        // The sent entity type tags are installed by name and drive the
        // redirectable helper: the added arrow is in, the dropped wind
        // charge is out.
        assert!(items.entity_type_in_tag("minecraft:redirectable_projectile", "minecraft:arrow"));
        assert!(game.is_redirectable_type("minecraft:arrow"));
        assert!(game.is_redirectable_type("minecraft:fireball"));
        assert!(!game.is_redirectable_type("minecraft:wind_charge"));
        assert!(game.entity_type_is("minecraft:redirectable_projectile", "minecraft:arrow"));
        assert!(!game.entity_type_is("minecraft:redirectable_projectile", "minecraft:wind_charge"));
        assert!(game.entity_type_in_tag("minecraft:arrow", "minecraft:redirectable_projectile"));
        assert!(
            !game.entity_type_in_tag("minecraft:wind_charge", "minecraft:redirectable_projectile")
        );
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let oak_fence = registry.default_state("minecraft:oak_fence").unwrap();
        assert!(game.world_climbing().get(stone).unwrap().is_climbable());
        assert!(!game.world_movement().get(oak_fence).unwrap().fence);
    }

    /// #21924: a server-synced custom item in an item tag keeps its place:
    /// resolving tag members through the builtin registry alone dropped it,
    /// shifting every positional list built from the tag.
    #[test]
    #[ignore = "daily"]
    fn a_servers_custom_item_tag_member_survives() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let builtin = game.remote.as_ref().unwrap().builtin.clone();
        let base = builtin.get("minecraft:item").unwrap().names.len() as i32;
        let mut entries: Vec<(String, Option<horizon_core::nbt::Tag>)> = (0..base as usize)
            .map(|_| ("minecraft:air".to_string(), None))
            .collect();
        entries.push(("custom:thing".to_string(), None));
        let mut registries = std::collections::HashMap::new();
        registries.insert("minecraft:item".to_string(), entries);
        game.remote.as_mut().unwrap().registries =
            std::sync::Arc::new(horizon_protocol::registry::Dynamic {
                registries,
                ..Default::default()
            });
        game.remote_update_tags(&UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:item".into(),
                tags: vec![TagEntry {
                    name: "minecraft:planks".into(),
                    ids: vec![base],
                }],
            }],
        });
        let items = game.items();
        assert_eq!(
            items.item_tag_order["minecraft:planks"],
            ["custom:thing"],
            "the custom member resolves through the dynamic registry"
        );
    }

    /// A remote client whose server syncs overridden or custom `minecraft:instrument`
    /// entries predicts the pack's sound, range, cooldown, and held-up duration.
    #[test]
    #[ignore = "daily"]
    fn remote_horn_prediction_reads_synced_pack_instruments() {
        use horizon_client::items::ItemStack;
        use horizon_core::nbt::Tag;

        let mut resources = None;
        let mut game = client(&mut resources);
        let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
        registries.registries.insert(
            "minecraft:instrument".into(),
            vec![
                (
                    "minecraft:ponder_goat_horn".into(),
                    Some(Tag::compound([
                        ("sound_event", Tag::String("test:ponder_override".into())),
                        ("use_duration", Tag::Float(3.0f32.to_bits())),
                        ("range", Tag::Float(32.0f32.to_bits())),
                    ])),
                ),
                (
                    "test:horn".into(),
                    Some(Tag::compound([
                        ("sound_event", Tag::String("test:custom_horn".into())),
                        ("use_duration", Tag::Float(5.0f32.to_bits())),
                        ("range", Tag::Float(48.0f32.to_bits())),
                    ])),
                ),
            ],
        );
        game.set_registries(std::sync::Arc::new(registries))
            .unwrap();
        // A predicted horn is bound to the local player, not a positional sound.
        let mut player = horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::ZERO,
        )
        .unwrap();
        player.entity_id = 42;
        game.player = Some(player);
        let remote = game.remote.as_mut().unwrap();
        remote.entity_id = 42;
        remote.logged_in = true;
        game.audio.engine.loaded = true;
        game.audio.engine.registry.add_file(
            "test",
            br#"{
                "ponder_override": {"sounds": ["test:ponder"]},
                "custom_horn": {"sounds": ["test:custom"]}
            }"#,
            &|_, _| true,
        );
        game.right = true;

        for (id, expected_sound, expected_volume, expected_ticks) in [
            (
                "minecraft:ponder_goat_horn",
                "test:ponder_override",
                2.0f32,
                60,
            ),
            ("test:horn", "test:custom_horn", 3.0f32, 100),
        ] {
            let mut stack = ItemStack::new("minecraft:goat_horn", 1);
            stack
                .data_mut()
                .set_other("minecraft:instrument", Some(Tag::String(id.into())));
            game.inventory[game.selected] = Some(stack.clone());
            game.cooldowns.remove("minecraft:goat_horn");
            game.using = None;
            // Client playback never enters the server's outbound sound queue.
            let before = game.audio.engine.active_instances();
            game.remote_use_instrument_body(&stack);

            let sounds: Vec<_> = game
                .audio
                .engine
                .active_instances()
                .into_iter()
                .filter(|id| !before.contains(id))
                .collect();
            assert_eq!(sounds.len(), 1, "{id}: expected one predicted horn sound");
            let sound = game.audio.engine.instance(sounds[0]).unwrap();
            assert_eq!(sound.identifier, expected_sound, "{id}");
            assert_eq!(sound.volume, expected_volume, "{id}");
            let cooldown = game
                .cooldowns
                .remaining()
                .find(|(group, _)| group.as_ref() == "minecraft:goat_horn")
                .map(|(_, ticks)| ticks);
            assert_eq!(cooldown, Some(expected_ticks), "{id}");
            assert!(game.using.is_some(), "{id}: predicted horn use started");
            for _ in 0..(expected_ticks - 1) {
                game.remote_tick_using_body();
                assert!(game.using.is_some(), "{id}: still held up");
            }
            game.remote_tick_using_body();
            assert!(game.using.is_none(), "{id}: stops after use_duration");
        }
    }
}
