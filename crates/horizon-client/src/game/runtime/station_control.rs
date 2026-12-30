//! Control-socket commands for menus and item components, so scripts can
//! drive the workstation screens (`horizon-ctl click-slot 600`, ...).
use super::{Game, Screen};
use horizon_client::{Result, items::ItemStack};
use serde_json::{Value, json};

pub(super) const HELP: &[&str] = &[
    "xp LEVELS                      add (or remove) experience levels",
    "setblock X Y Z BLOCK           place a block's default state (with its block entity)",
    "use X Y Z                      open the block's menu as if right-clicked",
    "click-slot ID [right] [shift]  click a menu slot (0-35 inventory, 300+ container, 600+ station, 650 result)",
    "click-gui X Y [right] [shift]  click at GUI pixel X Y relative to the menu's top-left corner",
    "book [next|back|take|sign|done] the open book or lectern: its page, or press one of its buttons",
    "type TEXT | type-back          type into the anvil name box / delete one character",
    "enchant ID LEVEL               enchant the held item (books store the enchantment)",
    "potion ITEM POTION             give a potion item (potion, splash_potion, lingering_potion, tipped_arrow)",
    "menu                           JSON dump of the open menu, carried stack and inventory",
    "effect ID SECONDS [AMPLIFIER]  give a status effect (effect clear removes all)",
    "effects                        list active status effects",
    "trade PROFESSION [LEVEL] [TYPE] open a villager trading menu (offers from the world's trade sequences)",
    "mount-menu [tame] [chest]      open the inventory of the nearest horse, donkey or mule (tame, chest set those)",
    "close                          close the open menu",
];
fn id(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}
fn stack_json(s: &ItemStack) -> Value {
    json!({
        "item": &*s.item,
        "count": s.count,
        "damage": s.damage,
        "enchantments": s.enchantments().iter().map(|(e, l)| json!([&**e, l])).collect::<Vec<_>>(),
        "stored_enchantments": s.stored_enchantments().iter().map(|(e, l)| json!([&**e, l])).collect::<Vec<_>>(),
        "repair_cost": s.repair_cost(),
        "custom_name": s.custom_name(),
        "potion": s.potion(),
        "trim": s.data().and_then(|d| d.trim.as_ref()).and_then(horizon_client::item_data::trim::named).map(|(m, p)| json!([m, p])),
    })
}

impl Game<'_> {
    fn click_at(&mut self, x: f32, y: f32, right: bool, shift: bool) {
        use winit::keyboard::KeyCode;
        let saved = self.cursor;
        self.cursor = (x, y).into();
        let held = shift.then(|| {
            horizon_client_input::modifiers::hold(
                &mut self.modifiers,
                &mut self.physical_keys,
                KeyCode::ShiftLeft,
            )
        });
        self.click_inventory(right);
        if let Some(held) = held {
            horizon_client_input::modifiers::restore(
                &mut self.modifiers,
                &mut self.physical_keys,
                held,
            );
        }
        self.cursor = saved;
    }
    pub(super) fn gui_origin(&self) -> Result<(f32, f32)> {
        let size = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
            .ok_or("no renderer yet")?;
        Ok(self.inventory_origin(&horizon_client::hud::HudBatch::new(
            size,
            self.settings.gui_scale_inputs(),
        )))
    }
    /// The menu's origin on the viewport slot geometry uses; works without a renderer.
    fn slot_origin(&self) -> (f32, f32) {
        let batch = horizon_client::hud::HudBatch::new(
            self.slot_viewport(),
            self.settings.gui_scale_inputs(),
        );
        self.inventory_origin(&batch)
    }
    /// Run the window's direct player-state tools on the integrated server's saved owner.
    /// `selected` is the window's hotbar slot: a `hotbar` in the same control poll has not
    /// reached the server yet.
    pub(in crate::game) fn owner_station_command(
        &mut self,
        words: &[&str],
        selected: usize,
    ) -> Result<Option<Value>> {
        let owner = self.serving.as_ref().ok_or("no integrated server")?.owner;
        let guest = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == owner && g.placed))
            .ok_or("the world's owner is not in the world yet")?;
        let conn = guest.conn;
        let dimension = super::Dim::from_name(guest.dimension);
        let result = self.in_owner_level(|game| {
            if game.dim != dimension {
                return Err("could not enter the owner's level".into());
            }
            game.as_guest(conn, |game| {
                game.selected = selected;
                game.station_command(words)
            })
            .ok_or("could not enter the owner's player state")?
        });
        if result.is_ok()
            && words[0] == "effect"
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.sync_all_effects();
        }
        result
    }

    /// Commands not known to control.rs; None when unknown here too.
    pub(in crate::game) fn station_command(&mut self, words: &[&str]) -> Result<Option<Value>> {
        let arg = |i: usize| {
            words
                .get(i)
                .copied()
                .ok_or_else(|| format!("{} needs more arguments", words[0]))
        };
        let flag = |name: &str| words.iter().skip(1).any(|w| *w == name);
        let ok = || Ok(Some(json!({ "ok": true })));
        match words.first().copied().unwrap_or("") {
            "xp" => {
                let n: i32 = arg(1)?.parse()?;
                self.give_levels(n);
                Ok(Some(json!({ "ok": true, "level": self.experience.level })))
            }
            "setblock" => {
                let pos = [arg(1)?.parse()?, arg(2)?.parse()?, arg(3)?.parse()?];
                let name = id(arg(4)?);
                if !self.set_state_named(pos, &name, &[])? {
                    return Err(format!("cannot place {name}").into());
                }
                if let Some(entity) = horizon_client::containers::BlockEntity::for_block(&name) {
                    self.world
                        .block_entities
                        .insert((pos[0], pos[1], pos[2]), entity);
                }
                self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
                ok()
            }
            "use" => {
                let pos = [arg(1)?.parse()?, arg(2)?.parse()?, arg(3)?.parse()?];
                self.open_block_effect_menu(pos);
                Ok(Some(
                    json!({ "ok": true, "station": self.station.as_ref().map(|s| format!("{:?}", s.kind)) }),
                ))
            }
            "click-slot" => {
                let slot: usize = arg(1)?.parse()?;
                if !self.slots().contains(&slot) {
                    return Err(format!("no slot {slot} on the open menu").into());
                }
                let (ox, oy) = self.slot_origin();
                let (sx, sy) = self.slot_position(slot);
                self.click_at(ox + sx + 8.0, oy + sy + 8.0, flag("right"), flag("shift"));
                ok()
            }
            "click-gui" => {
                let (x, y): (f32, f32) = (arg(1)?.parse()?, arg(2)?.parse()?);
                let (ox, oy) = self.gui_origin()?;
                self.click_at(ox + x, oy + y, flag("right"), flag("shift"));
                ok()
            }
            "type" => {
                let text = words[1..].join(" ");
                self.station_text(Some(&text), false);
                ok()
            }
            "type-back" => {
                self.station_text(None, true);
                ok()
            }
            "enchant" => {
                let e = id(arg(1)?);
                let level: u32 = arg(2)?.parse()?;
                if self.stations().enchantments.get(&e).is_none() {
                    return Err(format!("unknown enchantment {e}").into());
                }
                let held = self.inventory[self.selected]
                    .as_mut()
                    .ok_or("no held item")?;
                held.enchant(&e, level);
                self.apply_equipment();
                ok()
            }
            "book" => Ok(Some(self.book_control(words.get(1).copied())?)),
            "potion" => {
                let stack = ItemStack::new(&id(arg(1)?), 1).with_potion(&id(arg(2)?));
                let rest = self.add_stack_to_inventory(stack);
                Ok(Some(json!({ "ok": rest.is_none() })))
            }
            "menu" => {
                let slots: Vec<Value> = self
                    .slots()
                    .into_iter()
                    .filter_map(|i| {
                        let s = if i == 200 {
                            self.craft_result()
                        } else {
                            self.slot_mut(i).clone()
                        };
                        s.map(|s| json!({ "slot": i, "stack": stack_json(&s) }))
                    })
                    .collect();
                Ok(Some(json!({
                    "screen": if self.screen == Screen::Inventory { "inventory" } else { "other" },
                    "station": self.station.as_ref().map(|s| format!("{:?}", s.kind)),
                    "name": self.station.as_ref().map(|s| s.name.clone()),
                    "info": self.station_info(),
                    "carried": self.carried.as_ref().map(stack_json),
                    "level": self.experience.level,
                    "xp_seed": self.level.xp_seed,
                    "slots": slots,
                })))
            }
            "effect" => {
                if arg(1)? == "clear" {
                    self.potions.effects.clear();
                    return ok();
                }
                let def = horizon_client::brewing::effect(arg(1)?).ok_or("unknown effect")?;
                let seconds: i32 = arg(2)?.parse()?;
                let amp: i32 = words.get(3).map_or(Ok(0), |a| a.parse())?;
                self.potions
                    .effects
                    .add(horizon_client::effects::EffectInstance::new(
                        def.id,
                        seconds * 20,
                        amp,
                    ));
                ok()
            }
            "trade" => {
                let profession = arg(1)?.trim_start_matches("minecraft:").to_owned();
                if !horizon_client::mobs::villager::profession_table()
                    .entries()
                    .iter()
                    .any(|p| p.trade_set.as_deref() == Some(profession.as_str()))
                {
                    return Err(format!("unknown profession {profession}").into());
                }
                let level: i32 = words.get(2).map_or(Ok(1), |l| l.parse())?;
                let variant = id(words.get(3).copied().unwrap_or("plains"));
                self.open_merchant(&profession, &variant, level);
                ok()
            }
            "effects" => Ok(Some(
                json!({ "effects": self.effects_json(), "health": self.player.as_ref().map(|p| p.health.health()) }),
            )),
            "mount-menu" => {
                let eye = self.eye_position().ok_or("no player")?;
                let index = (0..self.mobs.len())
                    .filter(|&i| horizon_client::mobs::equine::is_equine(self.mobs[i].species()))
                    .min_by(|&a, &b| {
                        let d = |i: usize| {
                            let c = self.mobs[i].center();
                            (c[0] - eye[0]).powi(2)
                                + (c[1] - eye[1]).powi(2)
                                + (c[2] - eye[2]).powi(2)
                        };
                        d(a).total_cmp(&d(b))
                    })
                    .ok_or("no horse around")?;
                if flag("tame") {
                    self.mobs[index].extra.tame = true;
                }
                if flag("chest") {
                    self.mobs[index].extra.chested = true;
                }
                self.open_mount_menu(index);
                ok()
            }
            "close" => {
                // `DeathScreen.shouldCloseOnEsc` is false: only Respawn (or Title screen) leaves it.
                if self.screen == Screen::Dead {
                    return Err("the death screen can't be closed; use: respawn".into());
                }
                // The sign editor is an overlay, not a container: its own close sends the text.
                if self.sign_edit.is_some() {
                    self.close_sign_editor();
                    return ok();
                }
                self.close_container();
                self.set_screen(Screen::Playing);
                self.capture(true);
                ok()
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod close_tests {
    use super::Screen;

    /// The control tool's `close` leaves the death screen open, as vanilla's
    /// `DeathScreen.shouldCloseOnEsc` (false) does, and says how to leave it, rather than
    /// showing a dead player the playing screen.
    #[test]
    #[ignore = "daily"]
    fn the_control_close_keeps_the_death_screen() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.set_screen(Screen::Dead);
            let refused = game.station_command(&["close"]);
            assert!(
                refused.is_err_and(|e| e.to_string().contains("respawn")),
                "close on the death screen must refuse and point at respawn"
            );
            assert_eq!(game.screen, Screen::Dead);
        });
    }

    /// Escaping a grindstone station (the survival disenchant flow, #21433)
    /// returns to play: the station is cleared, the screen is Playing, and
    /// a movement key still physically held is held again, as KeyMapping.setAll
    /// on vanilla's grab does, so movement and jump work without re-pressing.
    /// macOS skips that restore in vanilla (InputQuirks), so the held-key
    /// assertion is gated the same way.
    #[test]
    #[ignore = "daily"]
    fn escaping_a_grindstone_station_restores_play_and_held_movement() {
        use crate::game::stations::{Kind, Station};
        use winit::keyboard::KeyCode;
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.station = Some(Station::new_kind(Kind::Grindstone, [0, 64, 0]));
            game.set_screen(Screen::Inventory);
            game.physical_keys.insert(KeyCode::KeyW);
            let _ = game.key_pressed(KeyCode::Escape, KeyCode::Escape);
            assert_eq!(
                game.screen,
                Screen::Playing,
                "escape closed the station screen"
            );
            assert!(game.station.is_none(), "escape cleared the station");
            #[cfg(not(target_os = "macos"))]
            assert!(
                game.keys.raw(&KeyCode::KeyW),
                "the held forward key is restored on close"
            );
        });
    }
}

#[cfg(test)]
mod slot_click_tests {
    use super::*;

    /// A headless client has no renderer (`--headless`), yet `click-slot` still clicks the
    /// menu slot with that id, not pixels.
    #[test]
    #[ignore = "daily"]
    fn click_slot_clicks_the_menu_without_a_renderer() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            assert!(game.renderer.is_none());
            game.set_screen(Screen::Inventory);
            game.inventory[30] = Some(ItemStack::new("minecraft:stone", 16));
            let reply = game
                .station_command(&["click-slot", "30"])
                .expect("click-slot runs without a renderer")
                .expect("click-slot is a station command");
            assert_eq!(reply["ok"], true);
            assert_eq!(
                game.carried.as_ref().map(|s| (&*s.item, s.count)),
                Some(("minecraft:stone", 16))
            );
            assert!(game.inventory[30].is_none());

            // Right click: one item from the carried stack joins a matching slot.
            game.inventory[31] = Some(ItemStack::new("minecraft:stone", 5));
            game.station_command(&["click-slot", "31", "right"])
                .unwrap();
            assert_eq!(game.carried.as_ref().map(|s| s.count), Some(15));
            assert_eq!(game.inventory[31].as_ref().map(|s| s.count), Some(6));

            // Shift click: the slot's stack moves into the empty hotbar.
            game.carried = None;
            game.inventory[31] = None;
            game.inventory[32] = Some(ItemStack::new("minecraft:stone", 4));
            game.station_command(&["click-slot", "32", "shift"])
                .unwrap();
            assert!(game.carried.is_none());
            assert!(game.inventory[32].is_none());
            let hotbar: Vec<_> = game.inventory[..9]
                .iter()
                .flatten()
                .map(|s| (&*s.item, s.count))
                .collect();
            assert_eq!(hotbar, [("minecraft:stone", 4)]);
        });
    }

    /// A slot id from another menu is refused before its position can land on a different
    /// slot: in the 2x2 inventory, the 3x3 grid's slot 108 would overlap inventory slot 14.
    #[test]
    #[ignore = "daily"]
    fn click_slot_refuses_a_slot_the_open_menu_does_not_offer() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            assert!(game.renderer.is_none());
            game.set_screen(Screen::Inventory);
            game.inventory[14] = Some(ItemStack::new("minecraft:stone", 7));
            let error = game
                .station_command(&["click-slot", "108"])
                .expect_err("slot 108 is not on the 2x2 inventory menu");
            assert!(error.to_string().contains("no slot 108"), "{error}");
            assert_eq!(game.inventory[14].as_ref().map(|s| s.count), Some(7));
            assert!(game.carried.is_none());
        });
    }

    /// Shift-clicking the crafting result moves only a whole result: when the inventory has
    /// room for just part of it, nothing is added and the ingredients stay in the grid.
    #[test]
    #[ignore = "daily"]
    fn shift_click_craft_result_without_room_keeps_the_grid_and_inventory() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            assert!(game.renderer.is_none());
            game.set_screen(Screen::Inventory);
            game.craft_grid[0] = Some(ItemStack::new("minecraft:oak_log", 1));
            let result = game.craft_recipe().expect("oak log recipe").1;
            assert_eq!((&*result.item, result.count), ("minecraft:oak_planks", 4));
            for slot in game.inventory.iter_mut() {
                *slot = Some(ItemStack::new("minecraft:dirt", 64));
            }
            game.inventory[35] = Some(ItemStack::new("minecraft:oak_planks", 62));
            let reply = game
                .station_command(&["click-slot", "200", "shift"])
                .unwrap()
                .unwrap();
            assert_eq!(reply["ok"], true);
            assert_eq!(game.inventory[35].as_ref().map(|s| s.count), Some(62));
            let planks: Vec<_> = game
                .inventory
                .iter()
                .flatten()
                .filter(|s| &*s.item == "minecraft:oak_planks")
                .map(|s| s.count)
                .collect();
            assert_eq!(planks, [62]);
            assert!(
                game.craft_grid[0]
                    .as_ref()
                    .is_some_and(|s| &*s.item == "minecraft:oak_log" && s.count == 1)
            );
            assert!(game.carried.is_none());
        });
    }
}
