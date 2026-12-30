use crate::game::native_machines::tests::server_game;
use horizon_client::items::ItemStack;
use mod_api::{
    Flow, Hooks, ItemDespawnEvent, ItemDespawnPreEvent, ItemExpireEvent, ModEntry, ServerHost,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Notices {
    asked: Vec<u32>,
    removed: Vec<u32>,
}

struct Claim(Arc<Mutex<Notices>>);

#[mod_api::__subscriptions]
impl Hooks for Claim {
    fn item_expire(&self, host: &mut dyn ServerHost, event: &mut ItemExpireEvent<'_>) {
        if event.stack.item().id(host) == "minecraft:apple" {
            event.extra_life = 40;
        }
    }

    fn item_despawn_pre(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ItemDespawnPreEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().asked.push(event.item.entity().id());
        if Some(event.level) == host.level("minecraft:overworld")
            && event.pos[0] < 8.0
            && event.stack.item().id(host) == "minecraft:diamond"
        {
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn item_despawn(&self, _: &mut dyn ServerHost, event: &mut ItemDespawnEvent<'_>) {
        self.0.lock().unwrap().removed.push(event.entity);
    }
}

#[test]
#[ignore = "daily"]
fn a_claim_renews_only_the_drops_that_would_expire_inside_it() {
    let notices = Arc::new(Mutex::new(Notices::default()));
    let claim = ModEntry::new("claim", Box::new(Claim(notices.clone())));
    mod_platform::testing::with_mods(vec![claim].into(), || {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        let [inside, outside, extended] = [
            ("minecraft:diamond", 2.5),
            ("minecraft:diamond", 12.5),
            ("minecraft:apple", 5.5),
        ]
        .map(|(name, x)| {
            game.spawn_item(ItemStack::new(name, 1), [x, 70.0, 8.5], [0.0; 3], 0);
            let drop = game.dropped.last_mut().unwrap();
            drop.age = 5999;
            drop.id
        });
        game.ticked_entities_through = u32::MAX;
        game.tick_items();

        let drops = game
            .dropped
            .iter()
            .map(|d| (d.id, d.age))
            .collect::<Vec<_>>();
        assert_eq!(drops, [(inside, 0), (extended, 5960)]);
        let notices = notices.lock().unwrap();
        assert_eq!(notices.asked, [inside, outside]);
        assert_eq!(notices.removed, [outside]);
    });
}
