//! Steps a modified client, a second player or the world's moving parts take: a click sent
//! again late, to another window or with another state; packets a survival player may not
//! use; both players on one container in the same tick; a donkey's chest; and a player who
//! walks out of reach of an open menu and clicks before the server's tick closes it.
use super::*;

/// Kinds of click: a pickup, a right-click pickup, a quick move, a double click, a number
/// key, a throw of one or of the whole stack.
const CLICKS: [(i8, i32); 7] = [(0, 0), (1, 0), (0, 1), (0, 6), (3, 2), (0, 4), (1, 4)];

impl Fuzz {
    /// One packet a modified client sends.
    pub(super) fn hostile(&mut self, game: &mut Game<'_>, conn: u32) {
        let (container, state, _) = window(game, conn);
        match self.rng.below(11) {
            0 => {
                // A click the client sent before, sent again: duplicated, reordered or late,
                // with the state and the window it had then.
                let Some(sent) = self.clicks.get(&conn).filter(|sent| !sent.is_empty()) else {
                    return;
                };
                let mut click = sent[self.rng.below(sent.len())].clone();
                if self.rng.chance(30) {
                    click.state = state;
                }
                self.free =
                    click.container == container && Self::result_slot(game, conn, click.slot);
                self.packet(game, conn, play::Serverbound::ContainerClick(click));
                self.count("hostile_click_again");
            }
            1 => {
                // A click on a window that is not open, or with a state the server never sent.
                let others = [container + 1, container - 1, 0, 100, -1];
                let other = match self.rng.chance(30) {
                    true => container,
                    false => others[self.rng.below(others.len())],
                };
                let state = [state, state - 1, state + 5, -1, 0][self.rng.below(5)];
                let slot = self.slot(game, conn);
                let (button, input) = CLICKS[self.rng.below(CLICKS.len())];
                self.free = other == container && Self::result_slot(game, conn, slot);
                let click = play::ContainerClick {
                    container: other,
                    state,
                    slot,
                    button,
                    input,
                    changed: vec![],
                    carried: None,
                };
                self.packet(game, conn, play::Serverbound::ContainerClick(click));
                self.count("hostile_click_elsewhere");
            }
            2 => {
                // The creative inventory's packet from a survival player: a slot set, or a
                // stack thrown out of the screen.
                let (item, max) = ITEMS[self.rng.below(ITEMS.len())];
                let count = 1 + self.rng.below(max as usize) as u32;
                let slot = [-1, 0, 1 + self.rng.below(45) as i16, 45, 46, 100][self.rng.below(6)];
                let stack = Some(ItemStack::new(item, count));
                let item = game.lan.as_mut().unwrap().hub.stack(&stack);
                let packet = play::SetCreativeModeSlot { slot, item };
                self.packet(game, conn, play::Serverbound::SetCreativeModeSlot(packet));
                self.count("hostile_creative_slot");
            }
            3 => {
                // Pick block: in survival it only moves a stack the player has.
                let blocks = [
                    CHESTS[0],
                    ENDER,
                    CRAFTER,
                    DISPLAYS[3].1,
                    DISPLAYS[6].1,
                    PLACED,
                ];
                let (x, y, z) = blocks[self.rng.below(blocks.len())];
                let packet = play::PickItemFromBlock {
                    pos: [x, y, z],
                    include_data: self.rng.chance(50),
                };
                self.packet(game, conn, play::Serverbound::PickItemFromBlock(packet));
                self.count("hostile_pick_block");
            }
            4 => {
                let mut targets: Vec<i32> = (game.armor_stands.iter().map(|stand| stand.id))
                    .chain(game.item_frames.iter().map(|frame| frame.id))
                    .chain(game.mobs.iter().map(|mob| mob.id))
                    .map(|id| id as i32)
                    .collect();
                targets.extend([12, 13]);
                let id = targets[self.rng.below(targets.len())];
                let packet = play::PickItemFromEntity {
                    id,
                    include_data: self.rng.chance(50),
                };
                self.packet(game, conn, play::Serverbound::PickItemFromEntity(packet));
                self.count("hostile_pick_entity");
            }
            5 => {
                // The crafter's slot toggle, for a slot that may hold a stack.
                let packet = play::ContainerSlotStateChanged {
                    slot: self.rng.below(12) as i32 - 1,
                    container: [container, container + 1][self.rng.below(2)],
                    enabled: self.rng.chance(50),
                };
                self.packet(
                    game,
                    conn,
                    play::Serverbound::ContainerSlotStateChanged(packet),
                );
                self.count("hostile_crafter_slot");
            }
            6 => {
                // A hotbar slot that does not exist, then a drop, a swap of hands or a use.
                let slot = [-1, 9, 40, 100][self.rng.below(4)];
                let carried = play::SetCarriedItem { slot };
                self.packet(game, conn, play::Serverbound::SetCarriedItem(carried));
                self.sequence += 1;
                let packet = match self.rng.below(4) {
                    3 => {
                        self.free = true;
                        play::Serverbound::UseItem(play::UseItem {
                            hand: 0,
                            yaw: 0.0,
                            pitch: 0.0,
                            sequence: self.sequence,
                        })
                    }
                    n => play::Serverbound::PlayerAction(play::PlayerAction {
                        action: [4, 5, 7][n],
                        pos: [0; 3],
                        direction: 0,
                        sequence: self.sequence,
                    }),
                };
                self.packet(game, conn, packet);
                self.count("hostile_hotbar_slot");
            }
            7 => {
                let item = [-1, 4, 100, i32::MAX, i32::MIN][self.rng.below(5)];
                let select = play::SelectTrade { item };
                self.packet(game, conn, play::Serverbound::SelectTrade(select));
                self.count("hostile_select_trade");
            }
            8 => {
                // Asks for creative mode or flight, or to respawn while alive.
                let packet = match self.rng.below(3) {
                    0 => play::Serverbound::ChangeGameMode(play::ChangeGameMode { mode: 1 }),
                    1 => play::Serverbound::PlayerAbilities(play::PlayerAbilitiesRequest {
                        flags: 0x0f,
                    }),
                    _ => play::Serverbound::ClientCommand(play::ClientCommand { action: 0 }),
                };
                self.packet(game, conn, packet);
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                assert!(
                    !guest.creative(),
                    "guest{conn} asked for creative mode and got it"
                );
                self.count("hostile_game_mode");
            }
            9 => {
                // The close of a window that is not open, then a click on the one that is.
                let other = [container + 1, -1, 0][self.rng.below(3)];
                let close = play::ContainerClose { container: other };
                self.packet(game, conn, play::Serverbound::ContainerClose(close));
                let slot = self.slot(game, conn);
                let (button, input) = CLICKS[self.rng.below(CLICKS.len())];
                self.free = Self::result_slot(game, conn, slot);
                self.click(game, conn, slot, button, input);
                self.count("hostile_close_elsewhere");
            }
            _ => {
                // A book signed in a slot the client names: it becomes another item.
                self.free = true;
                let slot = [-1, 0, 4, 8, 9, 40, 99][self.rng.below(7)];
                let title = self.rng.chance(50).then(|| "fuzz".to_owned());
                let book = play::EditBook {
                    slot,
                    pages: vec!["page".into()],
                    title,
                };
                self.packet(game, conn, play::Serverbound::EditBook(book));
                self.count("hostile_edit_book");
            }
        }
    }

    /// Both guests open one container and click its slots in turn, in one tick: the server
    /// handles each packet as it comes, and tells the clients only at the turn's end. One of
    /// them may then close, die, leave, or see the container broken.
    pub(super) fn shared(&mut self, game: &mut Game<'_>) {
        let targets = [CHESTS[0], DOUBLE[0], CHESTS[1], PLACED];
        let mut target = targets[self.rng.below(targets.len())];
        if !game.world.block_entities.contains_key(&target) {
            target = CHESTS[0];
        }
        self.note(format!("both guests open {target:?}"));
        for conn in [12, 13] {
            if !Self::dead(game, conn) {
                game.lan_open_container(conn, target);
                let index = game.guest_index(conn).unwrap();
                game.observe_finished_guest(index);
            }
        }
        let open = |game: &Game<'_>, conn| {
            let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            guest
                .menu
                .as_ref()
                .is_some_and(|menu| menu.pos == Some(target))
        };
        if !(open(game, 12) && open(game, 13)) {
            return;
        }
        self.count("shared_open");
        let before = placed(game);
        for _ in 0..2 + self.rng.below(10) {
            let conn = self.conn();
            let (container, state, size) = window(game, conn);
            let slot = match self.rng.chance(70) {
                true => self.rng.below(size) as i16,
                false => self.slot(game, conn),
            };
            let (button, input) = CLICKS[self.rng.below(CLICKS.len())];
            let click = play::ContainerClick {
                container,
                state,
                slot,
                button,
                input,
                changed: vec![],
                carried: None,
            };
            self.note(format!("guest{conn} {click:?}, untold"));
            self.clicks
                .entry(conn)
                .or_default()
                .push_back(click.clone());
            game.lan_guest_packet(conn, play::Serverbound::ContainerClick(click));
        }
        for conn in [12, 13] {
            let index = game.guest_index(conn).unwrap();
            game.observe_finished_guest(index);
        }
        if before != placed(game) {
            self.count("shared_clicks_moved_a_stack");
        }
        let conn = self.conn();
        match self.rng.below(6) {
            0 => {
                let container = window(game, conn).0;
                let close = play::ContainerClose { container };
                self.packet(game, conn, play::Serverbound::ContainerClose(close));
            }
            1 => self.die(game, conn),
            2 => self.reload(game, conn),
            3 if target == PLACED => self.dig(game, conn),
            3 => {
                // An operator breaks the chest under them and sets it back.
                self.free = true;
                self.operator = true;
                let (x, y, z) = target;
                self.console(game, &format!("setblock {x} {y} {z} air destroy"));
                let block = match target == DOUBLE[0] {
                    true => "chest[facing=east,type=left]",
                    false => "chest",
                };
                self.console(game, &format!("setblock {x} {y} {z} {block}"));
                self.count("shared_container_broken");
            }
            _ => {}
        }
        self.count("shared_clicks");
    }

    /// The donkey's chest: opened with a sneak-use, clicked, or the donkey dies with it.
    pub(super) fn donkey(&mut self, game: &mut Game<'_>, conn: u32) {
        let alive = |game: &Game<'_>, id| game.mobs.iter().any(|mob| mob.id == id && mob.alive());
        let Some(id) = self.donkey.filter(|&id| alive(game, id)) else {
            self.free = true;
            self.operator = true;
            self.summon_donkey(game);
            return;
        };
        let mounted = |game: &Game<'_>, conn| {
            let play = game.lan.as_ref().unwrap().play.get(&conn);
            play.and_then(|play| play.mount_window.as_ref())
                .map(|mount| mount.window)
        };
        match self.rng.below(6) {
            0..=1 => {
                // A real client sneaks with its input's shift flag, then uses the donkey.
                let sneak = play::PlayerInput { flags: 0x20 };
                self.packet(game, conn, play::Serverbound::PlayerInput(sneak));
                let interact = play::Interact {
                    id: id as i32,
                    hand: 0,
                    location: [0.0, 1.0, 0.0],
                    secondary: true,
                };
                self.packet(game, conn, play::Serverbound::Interact(interact));
                let stand = play::PlayerInput { flags: 0 };
                self.packet(game, conn, play::Serverbound::PlayerInput(stand));
                if mounted(game, conn).is_some() {
                    self.count("donkey_opened");
                }
            }
            2..=4 => {
                if mounted(game, conn).is_none() {
                    return;
                }
                let (_, _, size) = window(game, conn);
                let slot = match self.rng.chance(60) {
                    true => 2 + self.rng.below(size - 2) as i16,
                    false => self.slot(game, conn),
                };
                let (button, input) = CLICKS[self.rng.below(CLICKS.len())];
                self.click(game, conn, slot, button, input);
                if mounted(game, 12).is_some() && mounted(game, 13).is_some() {
                    self.count("donkey_clicked_by_both");
                }
                self.count("donkey_click");
            }
            _ => {
                // What it carries drops, and so does its chest.
                self.free = true;
                self.operator = true;
                self.console(game, "kill @e[type=minecraft:donkey]");
                for conn in [12, 13] {
                    let index = game.guest_index(conn).unwrap();
                    game.observe_finished_guest(index);
                }
                self.count("donkey_died");
            }
        }
    }

    /// A tamed donkey with a chest, which never moves.
    pub(super) fn summon_donkey(&mut self, game: &mut Game<'_>) {
        let summon = "summon donkey 2 64 8 {NoAI:1b,Invulnerable:1b,Tame:1b,ChestedHorse:1b}";
        if !self.console(game, summon) {
            return;
        }
        let donkey = game.mobs.last_mut().unwrap();
        donkey.extra.tame = true;
        donkey.extra.chested = true;
        self.donkey = Some(donkey.id);
        self.count("donkey_summoned");
    }

    /// The guest walks out of reach of their open menu and clicks before the server's tick
    /// closes it, then comes back.
    pub(super) fn wander(&mut self, game: &mut Game<'_>, conn: u32) {
        if window(game, conn).0 == 0 {
            return;
        }
        let far = [[13.0, 64.0, 13.0], [20.0, 64.0, -5.0]][self.rng.below(2)];
        self.note(format!("guest{conn} walks to {far:?}"));
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(conn, |guest| guest.place(far)).unwrap();
        for _ in 0..1 + self.rng.below(3) {
            let slot = self.slot(game, conn);
            let (button, input) = CLICKS[self.rng.below(CLICKS.len())];
            self.free |= Self::result_slot(game, conn, slot);
            self.click(game, conn, slot, button, input);
        }
        if self.rng.chance(70) {
            self.note("the menus' tick".into());
            game.lan_containers_tick();
            game.tick_lan_mount_menus();
            if window(game, conn).0 == 0 {
                self.count("wander_closed_the_menu");
            }
        }
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(conn, |guest| guest.place([3.0, 64.0, 5.0]))
            .unwrap();
        self.count("wander");
    }
}
