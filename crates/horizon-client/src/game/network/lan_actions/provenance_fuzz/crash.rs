//! A server save, and a crash: the process stops at once and the server starts again from
//! what is on the disk. The players come back from their files, the blocks, block entities
//! and entities from the chunk saves, and the ledger from its folder as the crash left it.
//!
//! A restart from a save that nothing wrote over must give back every item and every ID the
//! save had. Once something wrote to the disk after the save (a player's leave, a mod's write
//! to a player's file, a chunk's save of its own), the disk holds two moments, and a stack
//! can come back in two places: the ledger must then raise an alert on every ID it finds
//! twice. That ends the run, as a duplicate breaks the checks of every later step.
use super::*;
use std::collections::BTreeSet;

/// What a save leaves on the disk, as the test counts it.
pub(super) struct Saved {
    items: BTreeMap<String, u64>,
    ids: Vec<u64>,
    /// The IDs of each top-level stack: an alert on a shulker box speaks for what is in it.
    stacks: Vec<Vec<u64>>,
    /// The top-level item of each stack in `stacks`.
    names: Vec<String>,
}

/// The items and IDs a restart can bring back: what the players' files keep (not a crafting
/// grid, a station's inputs, a trade's payment, or a cursor the server did not retain), the
/// blocks, the ground, the displays, the mobs and the away player's file.
fn lasting(game: &Game<'_>) -> Saved {
    fn count(stack: &ItemStack, saved: &mut Saved) {
        *saved.items.entry(stack.item.to_string()).or_default() += u64::from(stack.count);
        if let Some(data) = stack.extra.as_deref() {
            for (_, child) in &data.container {
                count(child, saved);
            }
            for child in &data.bundle_contents {
                count(child, saved);
            }
        }
    }
    let mut saved = Saved {
        items: BTreeMap::new(),
        ids: Vec::new(),
        stacks: Vec::new(),
        names: Vec::new(),
    };
    let mut stacks: Vec<ItemStack> = Vec::new();
    for guest in &game.lan.as_ref().unwrap().hub.guests {
        let slots = (guest.inventory.iter())
            .chain(&guest.armor)
            .chain([&guest.offhand])
            .chain(&guest.ender_items)
            .chain(guest.retained_cursor.then_some(&guest.carried));
        stacks.extend(slots.flatten().cloned());
        stacks.extend(guest.retained_inputs.iter().cloned());
    }
    stacks.extend(block_stacks(game).into_iter().map(|(_, stack)| stack));
    let ground = game.dropped.iter().filter(|item| !flash(item));
    stacks.extend(ground.map(|item| item.stack.clone()));
    stacks.extend(displayed(game).into_iter().map(|(_, stack)| stack));
    stacks.extend(mob_stacks(game).into_iter().map(|(_, stack)| stack));
    for kind in [NativeInventoryKind::Player, NativeInventoryKind::Ender] {
        let away = game.native_inventory(AWAY, kind).unwrap();
        stacks.extend(away.slots.into_iter().flatten());
    }
    for stack in &stacks {
        count(stack, &mut saved);
        let inside: Vec<u64> = ids(stack).into_iter().filter(|id| *id != 0).collect();
        saved.ids.extend(&inside);
        saved.stacks.push(inside);
        saved.names.push(stack.item.to_string());
    }
    saved.ids.sort_unstable();
    saved
}

impl Saved {
    /// Each ID with the top-level stack it is in.
    fn describe(&self, ids: impl IntoIterator<Item = u64>) -> String {
        let one = |id: u64| {
            let at = self.stacks.iter().position(|inside| inside.contains(&id));
            format!("{id:#x} in {}", at.map_or("nothing", |at| &self.names[at]))
        };
        ids.into_iter().map(one).collect::<Vec<_>>().join(", ")
    }
}

/// What stands in for the ledger between its stop and its start: nothing reaches it.
struct Stopped;

impl Sink for Stopped {
    fn policy(&self) -> Policy {
        unreachable!("the ledger is stopped")
    }
    fn reserve(&self, _: u32) -> Range<u64> {
        unreachable!("the ledger is stopped")
    }
    fn transaction(&self, _: &Transaction<'_>) -> Verdict {
        unreachable!("the ledger is stopped")
    }
    fn census(&self, _: &Census<'_>) {
        unreachable!("the ledger is stopped")
    }
    fn alerts(&self, _: &mut Vec<Alert>) {}
    fn flush(&self, _: Flush) {}
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

impl Fuzz {
    /// A clean stop and start, which ends the ledger's recovery after a crash: the server
    /// saves, stops its ledger, opens it again and loads everything from the disk. The alerts
    /// of later steps are then not tagged post_crash, and none of them is expected.
    fn restart(&mut self, game: &mut Game<'_>) {
        self.save_all(game);
        self.note("the server stops and starts again".into());
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(None);
        self.sink.flush(Flush::Shutdown);
        let old = std::mem::replace(
            &mut self.sink,
            Arc::new(Recorder {
                inner: Arc::new(Stopped),
                alerts: Mutex::default(),
            }),
        );
        drop(Arc::into_inner(old).expect("one owner of the ledger at its stop"));
        let path = self.ledger.path();
        let Loaded::Active(inner) = horizon_antidupe::load_from_server_toml(&self.toml, path)
        else {
            panic!("the ledger does not open after a clean stop")
        };
        self.sink = Arc::new(Recorder {
            inner,
            alerts: Mutex::default(),
        });
        hub.set_provenance(Some(self.sink.clone()));
        self.start_from_disk(game);
        // The holds outlast the stop: the hub has taken them from the ledger already.
        let host = game.lan.as_ref().unwrap().hub.provenance_host();
        let held = host.and_then(|host| host.mod_held()).unwrap_or_default();
        for &id in held.iter() {
            if let Some(custody) = custody(game, id) {
                self.held.insert(id, custody);
            }
        }
        self.count(if held.is_empty() {
            "restart_without_holds"
        } else {
            "restart_with_holds"
        });
        self.saved = Some(lasting(game));
        self.count("restart");
    }

    /// `save-all flush` on a dedicated server: the chunks, the entities and every player's
    /// file, with the ledger's save census.
    pub(super) fn save_all(&mut self, game: &mut Game<'_>) {
        use crate::game::execution_role::ExecutionRole;
        let role = std::mem::replace(
            &mut game.options.execution_role,
            ExecutionRole::DedicatedServer,
        );
        self.note("the server saves (save-all flush)".into());
        let saved = game.save_game();
        game.options.execution_role = role;
        if let Err(error) = saved {
            panic!("the save failed: {error}");
        }
        self.saved = Some(lasting(game));
        self.dirty = false;
        self.count("save_all");
    }

    /// A copy of the ledger's folder once everything sent to its writer is on the disk: a
    /// save's barrier, then a second one, which waits for the checkpoint the first may queue.
    /// The writer is at rest, so the copy is the same on every run of a seed.
    fn ledger_at_rest(&mut self) -> tempfile::TempDir {
        self.sink.flush(Flush::Save);
        self.sink.flush(Flush::Save);
        let copy = tempfile::tempdir().unwrap();
        copy_dir(self.ledger.path(), copy.path());
        copy
    }

    /// The crash and the restart.
    pub(super) fn crash(&mut self, game: &mut Game<'_>) {
        let Some(saved) = self.saved.take() else {
            return;
        };
        self.free = true;
        self.operator = true;
        let dirty = std::mem::take(&mut self.dirty);
        self.note(format!(
            "the server crashes; the disk was written since the save: {dirty}"
        ));

        if let Some(to) = std::env::var_os("ANTIDUPE_FUZZ_SAVECOPY") {
            copy_dir(&game.save.root, std::path::Path::new(&to));
        }
        // The ledger opens a copy of its folder as the crash left it, with every write it was
        // sent.
        let copy = self.ledger_at_rest();
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_provenance(None);
        let Loaded::Active(inner) =
            horizon_antidupe::load_from_server_toml(&self.toml, copy.path())
        else {
            panic!("the ledger does not open after a crash")
        };
        self.sink = Arc::new(Recorder {
            inner,
            alerts: Mutex::default(),
        });
        self.ledger = copy;
        hub.set_provenance(Some(self.sink.clone()));

        self.start_from_disk(game);
        self.away_visits(game);
        let now = lasting(game);
        // A stack found away from its home is a pending sighting until its home's next census:
        // the first save after the start settles it.
        self.save_all(game);

        // The ledger's holds are those its folder kept.
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.drain_provenance_alerts();
        let alerts = std::mem::take(&mut *self.sink.alerts.lock().unwrap());

        let twice: BTreeSet<u64> = (now.ids.windows(2))
            .filter(|pair| pair[0] == pair[1])
            .map(|pair| pair[0])
            .collect();
        // A copy the ledger sees live in two places is a duplicate, whatever made it: only an
        // alert on a stack that is not now twice must wait for the crash's ambiguity to clear.
        let duplicate = |id: u64| {
            let mut stacks = now.stacks.iter().filter(|inside| inside.contains(&id));
            stacks.any(|inside| inside.iter().any(|id| twice.contains(id)))
        };
        let stray: Vec<_> = (alerts.iter())
            .filter(|alert| !alert.post_crash && !duplicate(alert.id.raw()))
            .collect();
        assert!(
            stray.is_empty(),
            "a restart raised alerts not tagged post_crash: {stray:#?}"
        );
        let alerted: BTreeSet<u64> = alerts.iter().map(|alert| alert.id.raw()).collect();
        let seen = |id: &u64| {
            let mut stacks = now.stacks.iter().filter(|inside| inside.contains(id));
            stacks.any(|inside| inside.iter().any(|id| alerted.contains(id)))
        };
        let missed: Vec<_> = twice.iter().filter(|id| !seen(id)).collect();
        let tick = game.lan.as_ref().unwrap().hub.ticks;
        let where_: Vec<String> = (missed.iter())
            .map(|&&id| {
                let owners: Vec<String> = (stacks(game).into_iter())
                    .filter(|(_, stack)| ids(stack).contains(&id))
                    .map(|(owner, _)| format!("{owner:?}"))
                    .collect();
                let query = Query::Trace(StackId::from_raw(id));
                let ledger = self.sink.query_as(0, &query, tick, Actor::Server).lines;
                format!("{id:#x} in {owners:?}; the ledger has {ledger:#?}")
            })
            .collect();
        assert!(
            missed.is_empty(),
            "the restart left {missed:x?} in two places and the ledger raised nothing; \
             {where_:#?}; it raised {alerts:#?}"
        );
        if !dirty {
            let names = saved.items.keys().chain(now.items.keys());
            let changed: BTreeSet<_> = names
                .filter(|item| saved.items.get(*item) != now.items.get(*item))
                .map(|item| {
                    format!(
                        "{item} {:?}->{:?}",
                        saved.items.get(item),
                        now.items.get(item)
                    )
                })
                .collect();
            assert!(
                changed.is_empty(),
                "a restart from a save nothing wrote over changed the items: {changed:?}"
            );
            // The ledger gives a new ID to a stack it found where its log, which is ahead of
            // the save, placed it elsewhere: only an ID it raised an alert on may change.
            let lost: Vec<_> = (saved.ids.iter())
                .filter(|id| !now.ids.contains(id))
                .collect();
            let gained = now.ids.iter().filter(|id| !saved.ids.contains(id)).count();
            let explained = |id: &&u64| {
                let mut stacks = saved.stacks.iter().filter(|inside| inside.contains(id));
                stacks.any(|inside| inside.iter().any(|id| alerted.contains(id)))
            };
            let unexplained: Vec<_> = lost.iter().filter(|id| !explained(id)).collect();
            let new: Vec<_> = now
                .ids
                .iter()
                .filter(|id| !saved.ids.contains(id))
                .collect();
            assert!(
                unexplained.is_empty() && gained <= lost.len(),
                "a restart from a save nothing wrote over changed the IDs {} without an alert; \
                 the new IDs are {}",
                saved.describe(unexplained.iter().map(|id| ***id)),
                now.describe(new.iter().map(|id| **id)),
            );
            self.count("crash_after_a_clean_save");
            if !lost.is_empty() {
                self.count("crash_gave_a_stack_a_new_id");
            }
        } else {
            self.count("crash_after_later_writes");
            if !twice.is_empty() {
                self.count("crash_left_an_id_twice_and_the_ledger_saw_it");
                self.ended = true;
            }
        }
        if !alerts.is_empty() {
            self.count("crash_post_crash_alerts");
        }
        if !self.ended {
            self.restart(game);
        }
    }

    /// The away player logs in and out again: the ledger sees what their file holds, as the
    /// server shows it at a login and a logout.
    fn away_visits(&mut self, game: &mut Game<'_>) {
        use horizon_client::lan::{Joined, guest::Guest};
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::atomic::{AtomicI32, AtomicUsize};
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut away = Guest::new(
            Joined {
                conn: 42,
                uuid: AWAY,
                name: "away".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            42,
            [3.0, 64.0, 5.0],
            10,
        );
        let prototypes = game.items().component_defaults.clone();
        let root = game.world_root.clone();
        let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(game));
        let host = game.lan.as_mut().unwrap();
        let tick = host.hub.ticks;
        let (_, provenance) = host.hub.provenance_parts();
        let mut provenance = provenance.expect("the ledger is on");
        assert!(playerdata::load_disk(&mut away, &root, &prototypes, true));
        let mut view = provenance.census_view(&max_stack);
        view.player(&mut away, true, false);
        view.saved_vehicle(&mut away);
        let held = view.finish();
        for pass in [Pass::Load, Pass::Save, Pass::Unload] {
            provenance.census(
                tick,
                pass,
                horizon_core::provenance::Place::Player(AWAY),
                &held,
            );
        }
        self.count("away_visits");
    }

    /// The start from the disk: what only the process held is gone, and the chunk, its
    /// entities and the players load from their saves.
    fn start_from_disk(&mut self, game: &mut Game<'_>) {
        let host = game.lan.as_mut().unwrap();
        for conn in [12, 13] {
            host.menus.remove(&conn);
            if let Some(play) = host.play.get_mut(&conn) {
                play.merchant = None;
                play.mount_window = None;
                play.lectern = None;
            }
            host.hub
                .update_guest(conn, |guest| {
                    guest.menu = None;
                    guest.placed = false;
                    guest.inventory.fill(None);
                    guest.armor.fill(None);
                    guest.offhand = None;
                    guest.carried = None;
                    guest.retained_cursor = false;
                    guest.craft_grid.fill(None);
                    guest.ender_items.fill(None);
                    guest.retained_inputs.clear();
                })
                .unwrap();
        }

        // The chunk's blocks and block entities from its save.
        let (registry, biomes) = (&game.pack.assets.registry, game.res.biomes());
        let mut loaded = game.save.load(0, 0, registry, biomes).unwrap();
        game.world.block_entities.clear();
        game.world.install_chunk_block_entities(&mut loaded);
        game.world.chunks.insert((0, 0), Arc::new(loaded));
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &census);

        // The entities from theirs: every kind the chunks' unload sweep removes goes first.
        game.dropped.clear();
        game.armor_stands.clear();
        game.item_frames.clear();
        game.mobs.clear();
        game.orbs.retain(|_| false);
        game.falling.retain(|_| false);
        game.others.retain(|_| false);
        game.boats.retain(|_| false);
        game.carts.retain(|_| false);
        game.tnts.retain(|_| false);
        game.rockets.retain(|_| false);
        game.tridents.retain(|_| false);
        game.paintings.retain(|_| false);
        game.creatures.projectiles.retain(|_| false);
        for (cx, cz) in (-1..=1).flat_map(|cx| (-1..=1).map(move |cz| (cx, cz))) {
            let tags = game.save.load_entities(cx, cz);
            if !tags.is_empty() {
                game.world.queue_entity_nbt((cx, cz), tags);
            }
        }
        game.spawn_loaded_entities();
        let kind = |game: &Game<'_>, name: &str| {
            let mut mobs = game.mobs.iter();
            mobs.find(|mob| mob.kind.id == name).map(|mob| mob.id)
        };
        self.villager = kind(game, "minecraft:villager").expect("the villager is saved") as i32;
        self.donkey = kind(game, "minecraft:donkey");

        // The players join again from their files.
        for conn in [12, 13] {
            game.lan_guest_joined(conn, &[], [3.0, 64.0, 5.0]);
            Self::client_loaded(game, conn);
            let index = game.guest_index(conn).unwrap();
            game.observe_finished_guest(index);
        }
        self.joined = true;
        self.drags.clear();
        self.clicks.clear();
        self.held.clear();
    }
}
