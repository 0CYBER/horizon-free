/// Install parts for the tick host's neighbour updates and `on_place` (#21398), for real-game
/// tests. Glass's `tick_block`, on its first tick, updates the neighbours of the redstone block
/// two east of it except its south side (`NeighboursExcept(South)`); on its second, tells the
/// block south of that redstone block that it changed (`neighbor_changed`). TNT's `on_place`
/// records where it landed, writes stone on top of itself and handles the placement, so the
/// template's own `onPlace` (priming beside power) never runs.
pub fn tick_neighbours_and_on_place_game_thread() {
    struct Ticker;
    #[mod_api::horizon_part]
    impl BlockPart for Ticker {
        fn tick_block(
            &self,
            level: &mut dyn crate::LevelWriteHost,
            event: &mut crate::TickBlockEvent,
        ) -> Flow {
            let power = [event.pos.x + 2, event.pos.y, event.pos.z];
            let Some(source) = level.block_state(power) else {
                return Flow::Continue;
            };
            let step = TICK_STEP.with(|s| s.replace(s.get() + 1));
            let done = if step == 0 {
                level.update_neighbors(
                    power,
                    source,
                    crate::NeighbourUpdate::NeighboursExcept(Direction::South),
                )
            } else {
                level.neighbor_changed([power[0], power[1], power[2] + 1], source)
            };
            TICK_WRITES.with(|w| w.borrow_mut().push(done));
            Flow::Continue
        }
    }
    struct Placed;
    #[mod_api::horizon_part]
    impl BlockPart for Placed {
        fn on_place(
            &self,
            level: &mut dyn crate::LevelWriteHost,
            event: &mut crate::OnPlaceEvent,
        ) -> Flow {
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            ON_PLACES.with(|p| p.borrow_mut().push((pos, event.moved)));
            if let Some(stone) = level.block_state_id("minecraft:stone") {
                level.set_block(
                    [pos[0], pos[1] + 1, pos[2]],
                    stone,
                    crate::BlockUpdateFlags::CLIENTS,
                );
            }
            Flow::Cancel
        }
    }
    struct PlaceMod;
    #[mod_api::__subscriptions]
    impl Hooks for PlaceMod {
        fn register(&self, r: &mut dyn Registrar, _: &crate::RegistrationContext) {
            let glass = r.block_key("minecraft:glass");
            r.block_part(glass, Ticker);
            let tnt = r.block_key("minecraft:tnt");
            r.block_part(tnt, Placed);
        }
    }
    TICK_STEP.with(|s| s.set(0));
    let mods: crate::Mods = vec![ModEntry::new("tick_place_test", Box::new(PlaceMod))].into();
    crate::__private::install(mods.clone());
    install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false).unwrap();
    mark_game_thread();
}

std::thread_local! {
    static TICK_STEP: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static TICK_WRITES: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
    static ON_PLACES: std::cell::RefCell<Vec<([i32; 3], bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What the glass part's ticks answered, taken.
pub fn tick_writes() -> Vec<bool> {
    TICK_WRITES.with(|w| std::mem::take(&mut *w.borrow_mut()))
}

/// Where the TNT part's `on_place` was told a TNT landed, and whether a piston moved it, taken.
pub fn on_places() -> Vec<([i32; 3], bool)> {
    ON_PLACES.with(|p| std::mem::take(&mut *p.borrow_mut()))
}
