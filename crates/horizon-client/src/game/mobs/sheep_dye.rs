use super::Game;
use horizon_client::{
    items::ItemStack,
    mobs::sheep_dye::{self, Answer, Held},
};

/// `ItemStack.is(SHEEP_WOOL_DYES)`; `tagged` is `None` without that tag. An older
/// server has none, and dyes with the dye items themselves.
fn is_wool_dye(tagged: Option<bool>, older_server: bool, dye_item: bool) -> bool {
    tagged.unwrap_or(older_server && dye_item)
}

impl Game<'_> {
    /// What `stack` is to a sheep, by this level's tags and the item abilities.
    pub(super) fn sheep_held(&self, stack: &ItemStack) -> Held {
        if self.stack_shears(stack, super::item_abilities::ability::SHEARS_HARVEST) {
            return Held::Shears;
        }
        let items = world_items!(self);
        let default = items.get(&stack.item).and_then(|i| i.dye.as_deref());
        let key = "minecraft:sheep_wool_dyes";
        // A client goes by the tags its server sent, in singleplayer too, where
        // `world_items!` has the game's own.
        let sent = self.remote.as_ref().and_then(|r| {
            let tag = r.registries.tags.get("minecraft:item")?.get(key);
            let id = r
                .builtin
                .get("minecraft:item")
                .and_then(|ids| ids.id(&stack.item));
            let id = id.or_else(|| r.registries.id("minecraft:item", &stack.item));
            Some(tag.map(|members| id.is_some_and(|id| members.contains(&id))))
        });
        let tagged = sent.unwrap_or_else(|| {
            let tag = items.item_tags.get(key);
            tag.map(|members| members.contains(&*stack.item))
        });
        let older_server = self
            .remote
            .as_ref()
            .is_some_and(|r| !r.session.server_version().is_pinned_layout());
        if !is_wool_dye(tagged, older_server, default.is_some()) {
            return Held::Other;
        }
        Held::WoolDye(sheep_dye::dye_color(stack, default))
    }

    /// A server's `Sheep.mobInteract` for the acting hand, but for the shearing
    /// itself. DYE_USE: PLAYERS, fixed pitch, excluding the actor, whose
    /// client plays it.
    pub(super) fn interact_sheep_dye(&mut self, index: usize) -> Answer {
        let Some(mut stack) = self.held().cloned() else {
            return Answer::Passed;
        };
        let held = self.sheep_held(&stack);
        let answer = sheep_dye::interact(&mut self.mobs[index], &mut stack, held, false);
        if let Answer::Dyed(_) = answer {
            self.play_mob_bound_sound(index, "minecraft:item.dye.use", 7, 1.0, 1.0, true);
            if !self.creative {
                *self.held_mut() = (stack.count > 0).then_some(stack);
            }
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::{with_client_game, with_game};
    use crate::game::{Game, InteractTarget, sculk::TEST_POSTED_EVENTS};
    use horizon_client::{
        first_person::Hand,
        items::ItemStack,
        mobs::{Mob, Who},
        motion::PlayerMotion,
    };
    use horizon_core::{geometry::Vec3, nbt::Tag};
    use horizon_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};
    use horizon_protocol::packets::play::Clientbound as C;
    use horizon_protocol::registry::Dynamic;
    use std::sync::Arc;

    fn sheep(game: &Game<'_>) -> Mob {
        let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
        Mob::new(7, kind, Vec3::new(2.5, 64.0, 2.5), 0.0)
    }

    /// `#sheep_food` with shears, as a mod may have it: the sheep answers before its food does.
    fn eats_shears(sheep: &mut Mob) {
        let kind = Arc::make_mut(&mut sheep.kind);
        kind.food = ["minecraft:shears".to_owned()].into();
    }

    /// `Sheep.mobInteract` on a client: shears and the dye of its own colour are
    /// CONSUME, so the click ends (the other hand gets no turn) without a swing or
    /// a sound. A shorn sheep passes any dye on.
    #[test]
    #[ignore = "daily"]
    fn a_sheeps_own_colour_and_shears_end_the_click_without_a_swing() {
        with_client_game(|g| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            g.connect_local(client, "sheep-click-test").unwrap();
            // (item, shorn, age, the click ends, the hand swings)
            for (item, sheared, age, ends, swings) in [
                ("red_dye", false, 0, true, false),
                ("red_dye", false, -24_000, true, false),
                ("blue_dye", false, 0, true, true),
                ("red_dye", true, 0, false, false),
                ("blue_dye", true, 0, false, false),
                ("shears", false, 0, true, false),
                ("shears", true, 0, true, false),
                ("shears", false, -24_000, true, false),
                ("stick", false, 0, false, false),
            ] {
                let mut sheep = sheep(g);
                sheep.extra.color = 14;
                sheep.extra.sheared = sheared;
                sheep.extra.age = age;
                g.mobs.clear();
                g.mobs.push(sheep);
                g.inventory[g.selected] = Some(ItemStack::new(&format!("minecraft:{item}"), 1));
                let case = format!("{item} sheared={sheared} age={age}");
                g.audio.capture = Some(Vec::new());
                assert_eq!(g.remote_mob_would_take(0, Hand::Main), ends, "{case}");
                assert!(g.audio.capture.as_ref().unwrap().is_empty(), "{case}");
                assert_eq!(g.remote_mob_takes(0, Hand::Main), ends, "{case}");
                assert_eq!(g.audio.capture.take().unwrap().len(), usize::from(swings));
                if ends {
                    assert_eq!(g.remote_mob_swings(0, Hand::Main), swings, "{case}");
                }
            }
            g.mobs[0].extra.color = 14;
            g.mobs[0].extra.sheared = false;
            g.mobs[0].extra.age = 0;
            // The stack's own `minecraft:dye` decides the colour: (item, component, ends, swings)
            let blue = ("minecraft:dye", Tag::String("blue".into()));
            let removed = ("!minecraft:dye", Tag::Compound(Default::default()));
            for (item, (key, value), ends, swings) in [
                ("minecraft:red_dye", blue.clone(), true, true),
                ("minecraft:red_dye", removed, true, false),
                ("minecraft:stone", blue, false, false),
            ] {
                let mut stack = ItemStack::new(item, 1);
                stack.data_mut().set_other(key, Some(value));
                g.inventory[g.selected] = Some(stack);
                assert_eq!(g.remote_mob_takes(0, Hand::Main), ends, "{item} {key}");
                if ends {
                    assert_eq!(g.remote_mob_swings(0, Hand::Main), swings, "{item} {key}");
                }
            }
            // A baby's food is SUCCESS, shears are not.
            g.mobs[0].extra.age = -24_000;
            eats_shears(&mut g.mobs[0]);
            g.inventory[g.selected] = Some(ItemStack::new("minecraft:shears", 1));
            assert!(g.remote_mob_takes(0, Hand::Main));
            assert!(!g.remote_mob_swings(0, Hand::Main));
            // The server's `#sheep_wool_dyes` decides what is a dye, on a server and in
            // singleplayer. Without the tag nothing is, but for an older server's dyes.
            for dye in [false, true] {
                assert_eq!(super::is_wool_dye(None, true, dye), dye);
                assert!(!super::is_wool_dye(None, false, dye));
                assert!(!super::is_wool_dye(Some(false), true, dye));
            }
            let (red, stick) = ("minecraft:red_dye", "minecraft:stick");
            let builtin = g.remote.as_ref().unwrap().builtin.clone();
            let id = |item: &str| builtin.get("minecraft:item").unwrap().id(item).unwrap();
            g.mobs[0].extra.age = 0;
            for own_world in [false, true] {
                if own_world {
                    let window = crate::game::integrated::serve_in_place(g);
                    g.serving = None;
                    g.integrated = Some(window);
                }
                for (tag, red_ends, stick_ends) in [
                    (Some(vec![red]), true, false),
                    (Some(vec![stick]), false, true),
                    (Some(Vec::new()), false, false),
                    (None, false, false),
                ] {
                    let tags = tag.iter().map(|members| TagEntry {
                        name: "minecraft:sheep_wool_dyes".into(),
                        ids: members.iter().map(|&m| id(m)).collect(),
                    });
                    let registry = RegistryTags {
                        registry: "minecraft:item".into(),
                        tags: tags.collect(),
                    };
                    let registries = vec![registry];
                    g.handle_packet(C::UpdateTags(UpdateTags { registries }))
                        .unwrap();
                    for (item, ends) in [(red, red_ends), (stick, stick_ends)] {
                        g.inventory[g.selected] = Some(ItemStack::new(item, 1));
                        let takes = g.remote_mob_would_take(0, Hand::Main);
                        assert_eq!(takes, ends, "{item} with {tag:?}, own world {own_world}");
                    }
                }
            }
            let _ = g.integrated.take();
            // A server's own item has its id from the registry that the server sent.
            let own = "custom:dye";
            let base = builtin.get("minecraft:item").unwrap().names.len();
            let mut entries = vec![("minecraft:air".to_owned(), None); base];
            entries.push((own.to_owned(), None));
            g.remote.as_mut().unwrap().registries = Arc::new(Dynamic {
                registries: [("minecraft:item".to_owned(), entries)].into(),
                ..Default::default()
            });
            for (ids, ends) in [(vec![base as i32], true), (vec![id(red)], false)] {
                let name = "minecraft:sheep_wool_dyes".into();
                let registries = vec![RegistryTags {
                    registry: "minecraft:item".into(),
                    tags: vec![TagEntry { name, ids }],
                }];
                g.handle_packet(C::UpdateTags(UpdateTags { registries }))
                    .unwrap();
                g.inventory[g.selected] = Some(ItemStack::new(own, 1));
                assert_eq!(g.remote_mob_would_take(0, Hand::Main), ends);
            }
            // A dye that a sheep also eats is a dye first, and dyeing swings: (dye, swings)
            Arc::make_mut(&mut g.mobs[0].kind).food = [red.to_owned()].into();
            for (dye, swings) in [("blue", true), ("red", false)] {
                let mut stack = ItemStack::new(red, 1);
                let dye = Tag::String(dye.into());
                stack.data_mut().set_other("minecraft:dye", Some(dye));
                g.inventory[g.selected] = Some(stack);
                assert!(g.remote_mob_takes(0, Hand::Main));
                assert_eq!(g.remote_mob_swings(0, Hand::Main), swings);
            }
        });
    }

    /// `Sheep.mobInteract` answers CONSUME for shears on a shorn sheep or a lamb,
    /// and for the dye of its own colour: nothing changes and no hand swings, but
    /// `Mob.interact` posts ENTITY_INTERACT, and PlayerInteractTrigger fires.
    #[test]
    #[ignore = "daily"]
    fn a_sheep_takes_a_click_that_changes_nothing() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.selected = 0;
            game.creative = false;
            let target = || {
                Some(InteractTarget {
                    id: 7,
                    location: [0.0; 3],
                })
            };
            game.level.player_uuid = Some([297, 9, 0, 1]);
            game.world_root = std::env::temp_dir()
                .join(format!("horizon-sheep-click-world-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&game.world_root);
            let pack = game.world_root.join("datapacks/sheep");
            let dir = pack.join("data/sheep/advancement");
            std::fs::create_dir_all(&dir).unwrap();
            let f = horizon_core::version::DATA_PACK_FORMAT;
            let meta = serde_json::json!({"pack": {"description": "sheep", "pack_format": f.0,
        "min_format": [f.0, f.1], "max_format": [f.0, f.1]}});
            std::fs::write(pack.join("pack.mcmeta"), meta.to_string()).unwrap();
            let click = serde_json::json!({"criteria": {
        "used": {"trigger": "minecraft:player_interacted_with_entity"}}});
            std::fs::write(dir.join("click.json"), click.to_string()).unwrap();
            // The pack's own dyes: a stick too, and no blue dye.
            let tags = pack.join("data/minecraft/tags/item");
            std::fs::create_dir_all(&tags).unwrap();
            let dyes = serde_json::json!({"replace": true,
        "values": ["minecraft:red_dye", "minecraft:stick"]});
            std::fs::write(tags.join("sheep_wool_dyes.json"), dyes.to_string()).unwrap();
            assert!(game.run_command("reload"));
            for (item, sheared, age, taken) in [
                ("minecraft:shears", true, 0, true),
                ("minecraft:shears", false, -24_000, true),
                ("minecraft:red_dye", false, 0, true),
                ("minecraft:red_dye", true, 0, false),
                ("minecraft:stick", true, 0, false),
                ("minecraft:stick", false, 0, true),
                ("minecraft:blue_dye", false, 0, false),
            ] {
                game.mobs.clear();
                game.mobs.push(sheep(game));
                game.mobs[0].extra.color = 14;
                game.mobs[0].extra.sheared = sheared;
                game.mobs[0].extra.age = age;
                eats_shears(&mut game.mobs[0]);
                game.inventory[0] = Some(ItemStack::new(item, 1));
                game.run_command("advancement revoke @s only sheep:click");
                assert!(!game.adv.progress.has("sheep:click", "used"));
                TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
                let swings = game.swings_started;
                assert_eq!(game.interact_mob(target()).unwrap(), taken, "{item}");
                assert_eq!(game.swings_started, swings, "{item}: no swing");
                let posted = TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap());
                let interact = (
                    "minecraft:entity_interact",
                    [2.5, 64.0, 2.5],
                    Some(Who::Player),
                );
                let expected = if taken { vec![interact] } else { Vec::new() };
                assert_eq!(posted, expected, "{item} {sheared} {age}");
                let used = game.adv.progress.has("sheep:click", "used");
                assert_eq!(used, taken, "{item} {sheared} {age}");
                let sheep = &game.mobs[0].extra;
                assert_eq!((sheep.color, sheep.sheared), (14, sheared), "{item}");
                let held = game.inventory[0].as_ref().unwrap();
                assert_eq!((held.count, held.damage), (1, 0), "{item}");
            }
            let _ = std::fs::remove_dir_all(&game.world_root);
        });
    }
}
