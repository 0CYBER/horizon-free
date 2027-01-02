use super::*;
use mod_api::{self, Hooks, LivingConversionPostEvent, ModEntry, ServerHost};
use std::sync::Mutex;

#[test]
#[ignore = "daily"]
fn post_only_listener_is_subscribed_without_a_pre_listener() {
    struct DefaultMod;
    #[mod_api::__subscriptions]
    impl Hooks for DefaultMod {}
    struct PostOnly(Arc<Mutex<Vec<(u32, u32)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for PostOnly {
        fn living_conversion_post(
            &self,
            _: &mut dyn ServerHost,
            event: &mut LivingConversionPostEvent<'_>,
        ) {
            assert_eq!(event.kind, "minecraft:zombie");
            assert_eq!(event.converted_kind, "minecraft:drowned");
            self.0.lock().unwrap().push((event.entity, event.converted));
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![
        ModEntry::new("default", Box::new(DefaultMod)),
        ModEntry::new("post", Box::new(PostOnly(seen.clone()))),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            for _ in 0..2 {
                game.next_entity += 1;
                let from = Mob::new(
                    game.next_entity,
                    zombie.clone(),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                let converted = game
                    .convert_to(
                        &from,
                        "minecraft:drowned",
                        horizon_client::mobs::conversion::Params::KEEP_ALL,
                        false,
                        |_, _| {},
                    )
                    .unwrap();
                let events = seen.lock().unwrap();
                assert_eq!(events.last(), Some(&(from.id, converted)));
            }
            assert!(!mod_api::__private::listened(
                mod_api::HookId::LivingConversionPre
            ));
            assert_eq!(seen.lock().unwrap().len(), 2);
        });
    });
}

/// `Mob.convertTo` copies the custom data before `addFreshEntity`, so a join listener sees
/// the zombie villager's data on the cured villager, and what it writes stays.
#[test]
#[ignore = "daily"]
fn a_join_listener_sees_and_replaces_the_cured_villagers_custom_data() {
    use crate::game::commands::Target;
    use horizon_client::mobs::{villager, zombie_villager::Cure};
    use horizon_core::nbt::{Compound, Tag};
    use mod_api::{EntityJoinLevelEvent, Flow};

    fn wave(n: i32) -> Tag {
        Tag::compound([("wave", Tag::Int(n))])
    }
    struct Joins(Arc<Mutex<Vec<Option<Tag>>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Joins {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            let entity = host.entity(event.entity).unwrap();
            let data = entity
                .nbt(host)
                .and_then(|nbt| nbt.get(&"data".into()).cloned());
            self.0.lock().unwrap().push(data);
            entity.merge_nbt(host, Compound::from([("data".into(), wave(4))]));
            Flow::Continue
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("joins", Box::new(Joins(seen.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let chunk = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            let kind = game.res.mob_types()["minecraft:zombie_villager"].clone();
            let mut from = Mob::new(502, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            villager::ext_mut(&mut from).cure = Some(Cure {
                time: 3,
                starter: None,
            });
            game.mobs.push(from);
            game.native_joins_skip();
            game.next_entity = 502;
            game.persist
                .raw
                .insert(502, Tag::compound([("data", wave(3))]));
            game.cure_zombie_villager(502);
            assert_eq!(*seen.lock().unwrap(), [Some(wave(3))]);
            assert_eq!(game.custom_data_of(Target::Mob(503)), Some(wave(4)));
        });
    });
}
