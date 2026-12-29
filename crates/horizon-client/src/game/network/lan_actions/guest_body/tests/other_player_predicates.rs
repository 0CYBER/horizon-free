//! `EntityPredicate` on a player who is not the one in place, as
//! `@a[predicate=...]` asks: it reads that player's own record (#28921).
use super::travel_marks_saved::scene;
use crate::game::commands::Target;
use horizon_client::{effects::EffectInstance, items::ItemStack};
use serde_json::json;

#[test]
#[ignore = "daily"]
fn another_players_equipment_effects_and_slots_are_read() {
    let mut resources = None;
    let mut g = scene(&mut resources);
    let holds = |g: &crate::game::Game<'_>, predicate: serde_json::Value| {
        let condition = json!({"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": predicate});
        let view = g.entity_view_of(Target::Guest(1));
        g.conditions_hold(&condition, Some(&view), view.position)
    };
    let helmet = json!({"minecraft:equipment": {"head": {"items": "minecraft:iron_helmet"}}});
    let shield = json!({"minecraft:equipment": {"offhand": {"items": "minecraft:shield"}}});
    let torch = json!({"minecraft:equipment": {"mainhand": {"items": "minecraft:torch"}}});
    let speed = json!({"minecraft:effects": {"minecraft:speed": {"amplifier": 1}}});
    let apples = json!({"minecraft:slots": {"hotbar.0": {"items": "minecraft:apple", "count": 3}}});
    let all = [helmet, shield, torch, speed, apples];
    for predicate in &all {
        assert!(
            !holds(&g, predicate.clone()),
            "{predicate}: they have nothing yet"
        );
    }
    g.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.inventory[0] = Some(ItemStack::new("minecraft:apple", 3));
        guest.inventory[4] = Some(ItemStack::new("minecraft:torch", 1));
        guest.selected = 4;
        guest.armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
        guest.offhand = Some(ItemStack::new("minecraft:shield", 1));
        guest.effects.add(EffectInstance::new("speed", 200, 1));
    });
    for predicate in &all {
        assert!(holds(&g, predicate.clone()), "{predicate}");
    }
    // In player 2's turn inside player 1's, player 1's record holds what the
    // server's own player had: it answers for neither.
    g.lan.as_mut().unwrap().hub.guests.push(super::guest(2));
    let nested = g.as_guest(1, |g| {
        g.as_guest(2, |g| all.iter().filter(|p| holds(g, (*p).clone())).count())
    });
    assert_eq!(nested, Some(Some(0)));
    for predicate in &all {
        assert!(holds(&g, predicate.clone()), "{predicate}: after the turns");
    }
}
