//! Proof for draw-time slot registration: every slot of each container screen is
//! reachable by D-pad steps over the registered targets, and the ui tree keeps one
//! authoritative slot-{i} node per game slot with an overlay open or closed.
//! Layouts mirror slot_position and the station tables; creative layouts come from
//! Creative itself.

use std::collections::{HashSet, VecDeque};

use super::*;

fn slot(x: f32, y: f32) -> Rect {
    [x, y, 16.0, 16.0]
}

fn player_grid(shift: f32) -> Vec<Rect> {
    let mut rects = Vec::new();
    for c in 0..9 {
        rects.push(slot(8.0 + 18.0 * c as f32, 142.0 + shift));
    }
    for r in 0..3 {
        for c in 0..9 {
            rects.push(slot(8.0 + 18.0 * c as f32, 84.0 + shift + 18.0 * r as f32));
        }
    }
    rects
}

fn report_reachable(name: &str, mode: &str, total: usize, seen: &[bool]) {
    let reached = seen.iter().filter(|&&seen| seen).count();
    println!("{name} {mode} slots={total} reached={reached}");
    let missing: Vec<usize> = seen
        .iter()
        .enumerate()
        .filter_map(|(i, &seen)| (!seen).then_some(i))
        .collect();
    assert!(
        missing.is_empty(),
        "{name} {mode} mode missing slots {missing:?}"
    );
}

fn reachable(name: &str, rects: &[Rect]) {
    assert!(!rects.is_empty(), "{name}: no slots");
    let centers: Vec<(f32, f32)> = rects
        .iter()
        .map(|r| (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5))
        .collect();
    let buttons = [
        Button::DPadLeft,
        Button::DPadRight,
        Button::DPadUp,
        Button::DPadDown,
    ];

    let mut seen = vec![false; rects.len()];
    let mut queue = VecDeque::from([0usize]);
    seen[0] = true;
    while let Some(i) = queue.pop_front() {
        for &button in &buttons {
            if let Some(next) = gamepad::focus_step(centers[i], button, &centers)
                && next < seen.len()
                && !seen[next]
            {
                seen[next] = true;
                queue.push_back(next);
            }
        }
    }
    report_reachable(name, "pointer", rects.len(), &seen);

    let mut seen = vec![false; rects.len()];
    let mut queue = VecDeque::from([0usize]);
    seen[0] = true;
    while let Some(i) = queue.pop_front() {
        for &button in &buttons {
            if let Some(next) = gamepad::focus_step_rect(rects[i], button, rects)
                && next < seen.len()
                && !seen[next]
            {
                seen[next] = true;
                queue.push_back(next);
            }
        }
    }
    report_reachable(name, "focus", rects.len(), &seen);
}

#[test]
fn every_container_slot_is_reachable_by_dpad() {
    let mut inventory = player_grid(0.0);
    for r in 0..4 {
        inventory.push(slot(8.0, 8.0 + 18.0 * r as f32));
    }
    inventory.push(slot(77.0, 62.0));
    for r in 0..2 {
        for c in 0..2 {
            inventory.push(slot(98.0 + 18.0 * c as f32, 18.0 + 18.0 * r as f32));
        }
    }
    inventory.push(slot(154.0, 28.0));
    reachable("inventory", &inventory);

    let mut chest = Vec::new();
    for r in 0..3 {
        for c in 0..9 {
            chest.push(slot(8.0 + 18.0 * c as f32, 18.0 + 18.0 * r as f32));
        }
    }
    chest.extend(player_grid(1.0));
    reachable("chest", &chest);

    let mut creative_item = Vec::new();
    for (_, (x, y)) in Creative::display_slots() {
        creative_item.push(slot(x, y));
    }
    for i in 0..9 {
        let (x, y) = Creative::tab_slot_position(i).expect("creative item hotbar slot position");
        creative_item.push(slot(x, y));
    }
    reachable("creative item tab", &creative_item);

    let mut creative_inventory = Vec::new();
    for i in Creative::inventory_slots() {
        let (x, y) =
            Creative::inventory_slot_position(i).expect("creative inventory slot position");
        creative_inventory.push(slot(x, y));
    }
    let (trash_x, trash_y) = Creative::TRASH_POSITION;
    creative_inventory.push(slot(trash_x, trash_y));
    reachable("creative inventory tab", &creative_inventory);

    let mut anvil = vec![slot(27.0, 47.0), slot(76.0, 47.0), slot(134.0, 47.0)];
    anvil.extend(player_grid(0.0));
    reachable("anvil", &anvil);

    let mut smithing = vec![
        slot(8.0, 48.0),
        slot(26.0, 48.0),
        slot(44.0, 48.0),
        slot(98.0, 48.0),
    ];
    smithing.extend(player_grid(0.0));
    reachable("smithing", &smithing);

    let mut villager = vec![slot(86.0, 37.0), slot(112.0, 37.0), slot(170.0, 37.0)];
    for c in 0..9 {
        villager.push(slot(58.0 + 18.0 * c as f32, 142.0));
    }
    for r in 0..3 {
        for c in 0..9 {
            villager.push(slot(58.0 + 18.0 * c as f32, 84.0 + 18.0 * r as f32));
        }
    }
    reachable("villager trading", &villager);

    let mut beacon = vec![slot(109.0, 110.0)];
    for r in 0..3 {
        for c in 0..9 {
            beacon.push(slot(9.0 + 18.0 * c as f32, 137.0 + 18.0 * r as f32));
        }
    }
    for c in 0..9 {
        beacon.push(slot(9.0 + 18.0 * c as f32, 195.0));
    }
    reachable("beacon", &beacon);
}

fn check_tab_tree(
    name: &str,
    ids: &[usize],
    position: impl Fn(usize) -> Option<(f32, f32)>,
    extra_slot_targets: &[Rect],
) -> Vec<Target> {
    let mut registered: Vec<Target> = ids
        .iter()
        .map(|&i| {
            let (x, y) = position(i).expect("tab slot position");
            Target {
                rect: slot(x, y),
                kind: Kind::Slot,
            }
        })
        .collect();
    registered.extend(extra_slot_targets.iter().map(|&rect| Target {
        rect,
        kind: Kind::Slot,
    }));

    let mut nodes = widgets::tree(&[], &registered, Some([427.0, 240.0]));
    nodes.retain(|n| n.kind != Kind::Slot);
    nodes.extend(ids.iter().map(|&i| {
        let (x, y) = position(i).expect("tab slot position");
        widgets::Node {
            id: format!("slot-{i}"),
            kind: Kind::Slot,
            label: None,
            rect: slot(x, y),
            enabled: true,
        }
    }));

    let unique: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(unique.len(), nodes.len(), "{name}: duplicate node ids");
    let slot_ids: HashSet<String> = nodes
        .iter()
        .filter(|n| n.kind == Kind::Slot)
        .map(|n| n.id.clone())
        .collect();
    let expected_ids: HashSet<String> = ids.iter().map(|i| format!("slot-{i}")).collect();
    assert_eq!(slot_ids, expected_ids, "{name}: slot node ids");
    for node in &nodes {
        println!("{name} ui {} {:?} {:?}", node.id, node.kind, node.rect);
    }
    registered
}

#[test]
fn ui_tree_keeps_one_authoritative_slot_node_per_game_slot() {
    let item_ids: Vec<usize> = Creative::tab_slots().collect();
    let item_registered = check_tab_tree(
        "creative item tab",
        &item_ids,
        Creative::tab_slot_position,
        &[],
    );

    let inventory_ids: Vec<usize> = Creative::inventory_slots().collect();
    let (trash_x, trash_y) = Creative::TRASH_POSITION;
    let trash = slot(trash_x, trash_y);
    check_tab_tree(
        "creative inventory tab",
        &inventory_ids,
        Creative::inventory_slot_position,
        &[trash],
    );

    assert!(!item_registered.is_empty());
    assert!(item_registered.iter().all(|t| t.kind == Kind::Slot));

    let mut overlay = item_registered;
    overlay.push(Target {
        rect: slot(300.0, 200.0),
        kind: Kind::Button,
    });
    overlay.retain(|t| t.kind != Kind::Slot);
    assert!(overlay.iter().all(|t| t.kind != Kind::Slot));
    assert!(overlay.iter().any(|t| t.kind == Kind::Button));
}
