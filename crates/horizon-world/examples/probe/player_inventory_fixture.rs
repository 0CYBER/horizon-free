use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use {
    horizon_core::equipment_slot::EquipmentSlot,
    horizon_world::{
        component_patch::{Patch, Prototype},
        item_stack_refs::{ItemStacks, StackRef},
        player_inventory::{EntityEquipment, InventoryRules, PlayerInventory},
    },
};
type Stack = StackRef<u8, usize, i32>;
type Inventory = PlayerInventory<u8, usize, i32>;
struct Rules;
impl InventoryRules<u8, usize, i32> for Rules {
    fn is_enchanted(&self, s: &Stack) -> bool {
        s.read().component(&4).is_some_and(|n| *n != 0)
    }
    fn is_damaged(&self, s: &Stack) -> bool {
        let s = s.read();
        s.component(&2).is_some()
            && s.component(&3).is_none()
            && s.component(&1).is_some()
            && s.component(&1)
                .copied()
                .unwrap_or(0)
                .max(0)
                .min(s.component(&2).copied().unwrap_or(0))
                > 0
    }
    fn has_custom_name(&self, s: &Stack) -> bool {
        s.read().component(&5).is_some()
    }
}
fn n(v: &Value, k: &str) -> i32 {
    v[k].as_i64().unwrap() as i32
}
fn opt(v: Option<i32>) -> String {
    v.map_or("none".into(), |n| n.to_string())
}
struct Output {
    out: io::BufWriter<fs::File>,
    ids: Vec<Stack>,
}
impl Output {
    fn snapshot(&mut self, s: &Stack) -> String {
        let id = self
            .ids
            .iter()
            .position(|v| v.same_reference(s))
            .unwrap_or_else(|| {
                self.ids.push(s.clone());
                self.ids.len() - 1
            });
        // 26.4 `ItemStack.isDamaged` clamps with `Math.clamp`, which throws
        // when a damageable stack's max damage is negative; the oracle
        // prints `!` for that throw.
        let damaged = {
            let r = s.read();
            let max = r.component(&2).copied();
            let damageable =
                max.is_some() && r.component(&3).is_none() && r.component(&1).is_some();
            if damageable && max.unwrap() < 0 {
                "!".to_owned()
            } else {
                Rules.is_damaged(s).to_string()
            }
        };
        let enchanted = Rules.is_enchanted(s);
        let s = s.read();
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
            id,
            s.item(),
            s.count,
            s.count(),
            s.pop_time,
            s.is_empty(),
            damaged,
            enchanted,
            (0..6)
                .map(|k| opt(s.component(&k).copied()))
                .collect::<Vec<_>>()
                .join(","),
            s.components
                .as_patch()
                .entries()
                .iter()
                .map(|(k, v)| format!("{k}={}", opt(*v)))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    fn all(&mut self, refs: &[Stack], inv: &[Inventory; 2], empty: &Stack) {
        for (i, s) in refs.iter().enumerate() {
            let s = self.snapshot(s);
            writeln!(self.out, "ref {i} {s}").unwrap();
        }
        for (i, c) in inv.iter().enumerate() {
            writeln!(
                self.out,
                "inventory {} {} {} {} {} {} {} {} {}",
                i,
                c.selected(),
                c.times_changed,
                c.free_slot(),
                c.suitable_hotbar(&Rules),
                c.is_empty(),
                c.count_item(0),
                c.count_item(1),
                c.count_item(2)
            )
            .unwrap();
            let slots = (0..43)
                .map(|j| self.snapshot(&c.get(j).unwrap()))
                .collect::<Vec<_>>()
                .join(" | ");
            writeln!(self.out, "slots {slots}").unwrap();
            let eq = c
                .equipment()
                .entries()
                .into_iter()
                .map(|(s, v)| {
                    format!(
                        "{}={}",
                        match s {
                            EquipmentSlot::MainHand => "MAINHAND",
                            EquipmentSlot::OffHand => "OFFHAND",
                            EquipmentSlot::Feet => "FEET",
                            EquipmentSlot::Legs => "LEGS",
                            EquipmentSlot::Chest => "CHEST",
                            EquipmentSlot::Head => "HEAD",
                            EquipmentSlot::Body => "BODY",
                            EquipmentSlot::Saddle => "SADDLE",
                        },
                        self.snapshot(&v)
                    )
                })
                .collect::<Vec<_>>()
                .join(" | ");
            writeln!(self.out, "equipment {eq}").unwrap();
            for (j, s) in refs.iter().enumerate() {
                // `findSlotMatchingCraftingIngredient` evaluates
                // `isUsableForCrafting` (hence `isDamaged`) on each non-empty
                // stick slot in order; a damageable slot with negative max
                // damage throws before any later slot is examined.
                let crafting = {
                    let mut text = "-1".to_owned();
                    for i in 0..36 {
                        let slot = c.get(i).unwrap();
                        let (throw, matched) = {
                            let r = slot.read();
                            if r.is_empty() || r.item() != 1 {
                                continue;
                            }
                            let max = r.component(&2).copied();
                            let throw = max.is_some_and(|m| m < 0)
                                && r.component(&3).is_none()
                                && r.component(&1).is_some();
                            let matched = !Rules.is_damaged(&slot)
                                && !Rules.is_enchanted(&slot)
                                && !Rules.has_custom_name(&slot)
                                && (s.read().is_empty() || s.read().same_item_components(&r));
                            (throw, matched)
                        };
                        if throw {
                            text = "!".to_owned();
                            break;
                        }
                        if matched {
                            text = i.to_string();
                            break;
                        }
                    }
                    text
                };
                writeln!(
                    self.out,
                    "query {} {} {} {}",
                    j,
                    c.contains(s),
                    c.find_matching(s),
                    crafting
                )
                .unwrap();
            }
        }
        let e = self.snapshot(empty);
        writeln!(self.out, "empty {e}").unwrap();
    }
}
pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arg = crate::args().nth(1).unwrap();
    let dir = Path::new(&arg);
    let mut out = io::BufWriter::new(fs::File::create(dir.join("rust.txt"))?);
    for line in fs::read_to_string(dir.join("inputs.txt"))?.lines() {
        let f: Value = serde_json::from_str(line)?;
        let stacks = ItemStacks::new(0);
        let empty = stacks.empty();
        let prototypes: Vec<_> = f["prototypes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                Prototype::new(p.as_array().unwrap().iter().map(|v| {
                    (
                        v[0].as_u64().unwrap() as usize,
                        v[1].as_i64().unwrap() as i32,
                    )
                }))
            })
            .collect();
        let mut refs: Vec<_> = f["stacks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                let item = n(v, "item");
                if item < 0 {
                    empty.clone()
                } else {
                    let s =
                        stacks.create(item as u8, n(v, "count"), prototypes[item as usize].clone());
                    s.write().pop_time = n(v, "pop");
                    s.write().components.restore_patch(&Patch::new(
                        v["patch"].as_array().unwrap().iter().map(|v| {
                            (
                                v[0].as_u64().unwrap() as usize,
                                v[1].as_i64().map(|n| n as i32),
                            )
                        }),
                    ));
                    s
                }
            })
            .collect();
        let equipment = EntityEquipment::new(empty.clone());
        let other = if f["shared_equipment"].as_bool().unwrap() {
            equipment.clone()
        } else {
            EntityEquipment::new(empty.clone())
        };
        let mut inv = [
            Inventory::new(stacks.clone(), equipment),
            Inventory::new(stacks.clone(), other),
        ];
        let order: [EquipmentSlot; 7] = std::array::from_fn(|i| {
            EquipmentSlot::from_inventory_slot(
                36 + f["equipment_order"][i].as_i64().unwrap() as i32,
            )
            .unwrap()
        });
        for (i, c) in inv.iter_mut().enumerate() {
            let initial = &f["inventories"][i];
            c.set_selected(n(initial, "selected")).unwrap();
            c.times_changed = n(initial, "changed");
            for p in initial["slots"].as_array().unwrap() {
                c.set(
                    p[0].as_i64().unwrap() as i32,
                    refs[p[1].as_u64().unwrap() as usize].clone(),
                )
                .unwrap();
            }
            if n(initial, "mainhand") >= 0 {
                c.equipment().set(
                    EquipmentSlot::MainHand,
                    refs[n(initial, "mainhand") as usize].clone(),
                );
            }
        }
        let mut w = Output {
            out,
            ids: vec![empty.clone()],
        };
        w.all(&refs, &inv, &empty);
        for op in f["ops"].as_array().unwrap() {
            let target = n(op, "inventory") as usize;
            let a = n(op, "a") as usize;
            let b = n(op, "b") as usize;
            let slot = n(op, "slot");
            let amount = n(op, "amount");
            let result = (|| -> Result<(), ()> {
                match op["kind"].as_str().unwrap() {
                    "get" => refs[b] = inv[target].get(slot).map_err(|_| ())?,
                    "set" => inv[target].set(slot, refs[a].clone()).map_err(|_| ())?,
                    "remove" => refs[b] = inv[target].remove(slot, amount),
                    "no-update" => refs[b] = inv[target].remove_no_update(slot).map_err(|_| ())?,
                    "remove-ref" => inv[target].remove_reference(&refs[a], &order),
                    "select" => inv[target].set_selected(slot).map_err(|_| ())?,
                    "selected" => refs[b] = inv[target].selected_item(),
                    "set-selected" => refs[b] = inv[target].set_selected_item(refs[a].clone()),
                    "remove-selected" => {
                        refs[b] = inv[target].remove_selected(op["all"].as_bool().unwrap())
                    }
                    "pick" => inv[target].pick_slot(slot, &Rules).map_err(|_| ())?,
                    "add-pick" => inv[target].add_and_pick(refs[a].clone(), &Rules),
                    "clear" => inv[target].clear(),
                    "changed" => inv[target].changed(),
                    "replace" => {
                        let other = n(op, "other") as usize;
                        if other == target {
                            inv[target].replace_self();
                        } else {
                            let (first, second) = inv.split_at_mut(1);
                            if target == 0 {
                                first[0].replace_with(&second[0]);
                            } else {
                                second[0].replace_with(&first[0]);
                            }
                        }
                    }
                    "equip" => {
                        refs[b] = inv[target].equipment().set(
                            EquipmentSlot::ALL[n(op, "equipment") as usize],
                            refs[a].clone(),
                        )
                    }
                    "get-equip" => {
                        refs[b] = inv[target]
                            .equipment()
                            .get(EquipmentSlot::ALL[n(op, "equipment") as usize])
                    }
                    "alias" => refs[b] = refs[a].clone(),
                    "copy" => refs[b] = stacks.copy(&refs[a]),
                    "count" => refs[a].write().count = amount,
                    "component" => {
                        refs[a]
                            .write()
                            .components
                            .set(
                                n(op, "key") as usize,
                                op["value"].as_i64().map(|n| n as i32),
                            )
                            .map_err(|_| ())?;
                    }
                    _ => panic!("operation"),
                }
                Ok(())
            })();
            writeln!(
                w.out,
                "result {}",
                if result.is_ok() { "ok" } else { "error" }
            )?;
            w.all(&refs, &inv, &empty);
        }
        out = w.out;
    }
    Ok(())
}
