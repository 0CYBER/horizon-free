//! Test support, enabled by the `testing` feature: scoped trait-mod installation
//! ([`with_dispatch`]), and [`FakeHost`], a host built from small fakes so that a mod's tests run
//! without starting the game.
//!
//! ```
//! use mod_api::testing::FakeHost;
//! use mod_api::prelude::ItemsHost;
//! use mod_api::{HostTransaction, ITEMS, ItemResource, ItemStack, ServerHost, move_resources};
//!
//! let mut host = FakeHost::new();
//! let level = host.level.level();
//! host.level.block_entity([0, 64, 0]).with_items(1);
//! host.level.block_entity([1, 64, 0]).with_items(1);
//! let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
//! host.registries.resolve_items([stone_id.clone()]).unwrap();
//! let stone = ItemStack::new(host.item_key(&stone_id).unwrap(), 5).unwrap();
//! host.level.block_entity([0, 64, 0]).items.as_mut().unwrap().slots[0] = Some(stone);
//!
//! let server: &mut dyn ServerHost = &mut host;
//! let from = level.capability(server, &ITEMS, [0, 64, 0], None).unwrap();
//! let into = level.capability(server, &ITEMS, [1, 64, 0], None).unwrap();
//! let moved = server.transaction(|host, tx| {
//!     move_resources(host, &from, &into, |_: &ItemResource| true, 3, tx)
//! });
//! assert_eq!(moved.ok(), Some(3));
//! let into = host.level.block_entity_at([1, 64, 0]).unwrap().items.as_ref().unwrap();
//! assert_eq!(into.count("minecraft:stone"), 3);
//! ```
#[path = "testing/journal.rs"]
mod journal;
#[path = "testing/level.rs"]
mod level;
#[path = "testing/players.rs"]
mod players;
#[path = "testing/registries.rs"]
mod registries;
#[path = "testing/services.rs"]
mod services;

/// An item forward reference missing from a fake's load-owned catalog.
pub use crate::parts::ItemKeyError;
pub use journal::FakeJournal;
pub use level::{
    FakeBattery, FakeBlockEntity, FakeContainer, FakeEntity, FakeGameEvent, FakeLevel, FakeSound,
    FakeTank,
};
pub use players::{FakePlayer, FakePlayers};
pub use registries::FakeRegistries;
pub use services::{FakeCommands, FakeMessages};

use std::path::PathBuf;

use crate::item::transaction::{Transaction, TransactionSeal};
use crate::runtime::Installed;
use crate::world::ticket_controller::{ControllerInfo, TEST_CONTROLLERS};
use crate::{
    Backend, BackendMut, BackendMutRef, BackendRef, BlockEntityError, BlockEntityRef,
    BlockEntityTypeKey, BlockSide, ClientHost, Commands, Compound, EntityRef, FluidStack, Host,
    ItemPlace, ItemStack, LevelRef, Messages, Mods, PlayerRef, Players, ServerHost, TEST_MODS, Tag,
    Text, TicketController, WorldEpoch,
};

/// The world epoch of every fake's handles.
const FAKE_EPOCH: u64 = 1;

/// Run a closure with these owned mods on this thread, restoring the previous list on exit.
///
/// The test allocation is leaked because dispatch exposes a static slice. Nested scopes and
/// panic unwinding restore the preceding list; other threads are unaffected.
// hidden: API-owned test setup uses this vocabulary fixture, not mod authoring code.
#[doc(hidden)]
pub fn with_dispatch<R>(mods: Mods, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<&'static Installed>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_MODS.set(self.0);
        }
    }
    let installed = Box::leak(Box::new(Installed::new(mods)));
    let _restore = Restore(TEST_MODS.replace(Some(installed)));
    f()
}

// A resolved game table belongs to exactly one installation, too. Never serve
// one game's tag bindings when temporarily running another game's callbacks.
struct RestoreParts(Option<(Option<crate::parts::Fixture>, crate::parts::GamePartsLookup)>);

impl RestoreParts {
    fn save() -> Self {
        Self(Some((
            crate::parts::TEST_PARTS.with_borrow(Clone::clone),
            crate::parts::GAME_PARTS.with_borrow(Clone::clone),
        )))
    }

    fn replace(next: Option<crate::parts::Fixture>) -> Self {
        Self(Some((
            crate::parts::TEST_PARTS.replace(next),
            crate::parts::GAME_PARTS.take(),
        )))
    }
}

impl Drop for RestoreParts {
    fn drop(&mut self) {
        if let Some((fixture, game)) = self.0.take() {
            let previous = crate::parts::TEST_PARTS.replace(fixture);
            let resolved = crate::parts::GAME_PARTS.replace(game);
            drop((previous, resolved));
        }
    }
}

/// Run a closure while saving this thread's Parts snapshot and restoring it on exit or unwind.
///
/// Nested scopes and panic unwinding restore the preceding snapshot; other threads are unaffected.
// hidden: API-owned test setup uses this vocabulary fixture, not mod authoring code.
#[doc(hidden)]
pub fn with_parts_scope<R>(f: impl FnOnce() -> R) -> R {
    let _restore = RestoreParts::save();
    f()
}

/// Rebuild a fixture's Parts snapshot from a fresh registration epoch on this thread.
///
/// On success the replacement stays installed. An error or unwinding restores the previous snapshot.
/// Production registries remain frozen; only game fixtures that need a complete key table
/// after their initial synthetic registration should use this.
// hidden: only the shared game fixtures in horizon-mod-api rebuild their Parts epoch; not API.
#[doc(hidden)]
pub fn rebuild_parts<R, E>(f: impl FnOnce() -> Result<R, E>) -> Result<R, E> {
    let mut restore = RestoreParts(Some((
        crate::parts::TEST_PARTS.take(),
        crate::parts::GAME_PARTS.with_borrow_mut(crate::parts::GamePartsLookup::detach),
    )));
    let result = f();
    if result.is_ok() {
        restore.0 = None;
    }
    result
}

#[cfg(test)]
#[test]
fn rebuilding_fixture_parts_commits_success_and_restores_on_error_or_unwind() {
    use crate::parts::{custom_stat_declarations, install_input, installation::InstalledInput};
    let install = |id: &str| {
        install_input(InstalledInput {
            custom_stats: vec![id.into()],
            ..Default::default()
        });
    };
    install("fixture:old");
    let result: Result<(), ()> = rebuild_parts(|| {
        assert!(custom_stat_declarations().is_empty());
        install("fixture:new");
        Ok(())
    });
    assert_eq!(result, Ok(()));
    assert_eq!(&*custom_stat_declarations(), &["fixture:new"]);
    let result: Result<(), &str> = rebuild_parts(|| {
        install("fixture:failed");
        Err("fixture refused")
    });
    assert_eq!(result, Err("fixture refused"));
    assert_eq!(&*custom_stat_declarations(), &["fixture:new"]);
    let panic = std::panic::catch_unwind(|| {
        let _: Result<(), ()> = rebuild_parts(|| {
            install("fixture:panicked");
            panic!("fixture refused");
        });
    });
    assert!(panic.is_err());
    assert_eq!(&*custom_stat_declarations(), &["fixture:new"]);
}

#[cfg(test)]
#[test]
fn replacing_parts_releases_the_table_after_the_last_reader_and_keeps_keys_local() {
    use crate::__private::{
        block_definitions, block_key, block_key_id, registry_installation_identity,
        resolve_block_keys,
    };
    use crate::parts::{
        custom_stat_declarations, install_input, installation::InstalledInput, installed,
    };
    use std::sync::Arc;

    let install = |name: &str| {
        install_input(InstalledInput {
            custom_stats: vec![name.into()],
            ..Default::default()
        });
        resolve_block_keys([name], |_| {
            horizon_mod_runtime::block_definitions::BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        })
        .unwrap();
    };

    let last = with_parts_scope(|| {
        install("first:lamp");
        let first = Arc::downgrade(&installed().unwrap());
        let epoch = registry_installation_identity();
        let name = block_key_id(block_key("first:lamp").unwrap()).unwrap();
        let stats = custom_stat_declarations();
        let metadata = block_definitions().unwrap();
        let worker = inherit_mods(move |_: &()| {
            assert_eq!(registry_installation_identity(), epoch);
            assert!(block_key("first:lamp").is_some());
            assert!(block_key("second:lamp").is_none());
        });

        install("second:lamp");
        assert_ne!(registry_installation_identity(), epoch);
        assert!(block_key("first:lamp").is_none());
        assert!(block_key("second:lamp").is_some());
        assert_eq!(&*custom_stat_declarations(), &["second:lamp"]);
        assert_eq!(&*stats, &["first:lamp"]);
        drop(stats);
        assert!(
            first.upgrade().is_some(),
            "pending inherited work owns its snapshot"
        );
        std::thread::spawn(move || worker(&())).join().unwrap();
        assert!(
            first.upgrade().is_none(),
            "retaining definitions must not pin Parts"
        );
        assert_eq!(name, "first:lamp");
        assert_eq!(metadata.names.id(0), Some("first:lamp"));
        assert_eq!(
            block_definitions().unwrap().names.id(0),
            Some("second:lamp")
        );
        Arc::downgrade(&installed().unwrap())
    });
    assert!(
        last.upgrade().is_none(),
        "scope exit must release its installation"
    );
}

#[cfg(test)]
#[test]
fn resolving_a_block_cannot_publish_into_a_replacement_installation() {
    use crate::__private::{block_key, resolve_block_keys};
    use crate::parts::{install_input, installation::InstalledInput};
    with_parts_scope(|| {
        install_input(InstalledInput::default());
        resolve_block_keys(["old:lamp"], |_| {
            install_input(InstalledInput::default());
            horizon_mod_runtime::block_definitions::BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        })
        .unwrap();
        assert!(block_key("old:lamp").is_none());
    })
}

/// Capture this thread's test installation for work sent to another thread.
///
/// Production installations are process-wide. Tests isolate them per thread; a worker
/// using an owning thread's immutable resource graph must see that same installation.
pub fn inherit_mods<A, R, F: FnOnce(&A) -> R + Send>(f: F) -> impl FnOnce(&A) -> R + Send {
    let installed = crate::runtime::installed();
    let parts = crate::parts::TEST_PARTS.with_borrow(Clone::clone);
    let controllers = TEST_CONTROLLERS.with_borrow(Clone::clone);
    let poses = crate::client::arm_pose::inherit_poses();
    move |argument| {
        struct Restore(Option<&'static Installed>);
        impl Drop for Restore {
            fn drop(&mut self) {
                TEST_MODS.set(self.0);
            }
        }
        let _restore = Restore(TEST_MODS.replace(installed));
        let _parts = RestoreParts::replace(parts);
        let _controllers = RestoreControllers(TEST_CONTROLLERS.replace(controllers));
        let _poses = poses();
        f(argument)
    }
}

/// The ticket controller with this id that the mods of the enclosing `with_mods` registered.
pub fn ticket_controller(id: &str) -> Option<TicketController> {
    TicketController::from_id(id)
}

struct RestoreControllers(Option<std::sync::Arc<[ControllerInfo]>>);
impl Drop for RestoreControllers {
    fn drop(&mut self) {
        TEST_CONTROLLERS.set(self.0.take());
    }
}

// no wire: in-process testing harness state, not a mod boundary payload.
/// A server and client host for tests, composed of one fake per service: the registries, the
/// players, one level, the commands and messages services, and the transaction journal, which
/// keeps the players and the level on each transaction and puts them back when it aborts.
///
/// Set a test's world up through the fakes' fields, run the code under test with
/// `&mut host` as its `&mut dyn ServerHost`, then read the fakes back. A host method no fake
/// answers panics, naming the method, as a test double's would. The host has no client
/// backend, so client handle writes refuse.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FakeHost {
    /// The registries.
    pub registries: FakeRegistries,
    /// The players online.
    pub players: FakePlayers,
    /// The one level.
    pub level: FakeLevel,
    /// The command service.
    pub commands: FakeCommands,
    /// The message service.
    pub messages: FakeMessages,
    /// The transaction journal over the players, the level and the holders' attachments.
    pub journal: FakeJournal<(
        FakePlayers,
        FakeLevel,
        horizon_mod_runtime::attachments::Attachments,
    )>,
    /// The sounds played in the level, in order. Like the game's, they are sent as they are
    /// played: an aborted transaction does not take them back.
    pub sounds: Vec<FakeSound>,
    /// The game events sent in the level, in order, kept as the sounds are.
    pub game_events: Vec<FakeGameEvent>,
    /// The holders' attachments: a lone map answers for any holder.
    pub attachments: horizon_mod_runtime::attachments::Attachments,
    /// The world folder answered by [`crate::prelude::ConfigServerHost::world_dir`], if a test
    /// sets one. Defaults to `None` (no world open). The fake creates nothing on disk; a test
    /// passes a temporary folder it owns.
    pub world_dir: Option<PathBuf>,
}

impl FakeHost {
    /// A host with an empty overworld, no players and no mods loaded.
    pub fn new() -> Self {
        Self::default()
    }
    /// Freeze the current load's entity-type table after declaring the fake world's entities.
    /// Includes requested mod keys, the player type and every kind in this host's level.
    /// Repeated setup may use already resolved kinds, but cannot extend the frozen table.
    pub fn resolve_entity_types(&mut self) -> Result<(), Vec<String>> {
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        let requests = crate::parts::requested_keys();
        let mut ids: Vec<_> = requests
            .entity_types
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        ids.push("minecraft:player");
        ids.extend(
            self.level
                .entities
                .values()
                .map(|entity| entity.kind.as_str()),
        );
        if crate::parts::installed()
            .is_some_and(|installed| installed.resolved_entity_types.get().is_some())
        {
            let errors: Vec<_> = ids
                .into_iter()
                .filter(|id| crate::content::registry_keys::resolved_entity_type_key(id).is_none())
                .map(|id| {
                    format!("fake entity kind {id} was not declared before entity-type resolution")
                })
                .collect();
            return if errors.is_empty() {
                Ok(())
            } else {
                Err(errors)
            };
        }
        crate::content::registry_keys::resolve_entity_types(ids)
    }
    /// Player `uuid` online as entity `entity` in the level, joined if missing.
    pub fn join(&mut self, uuid: u128, entity: u32) -> &mut FakePlayer {
        self.players.join(uuid, entity, self.level.level())
    }

    /// A queued bucket sound and game event, as the game plays them at the outermost commit.
    fn play_fluid_effects(&mut self, queued: level::QueuedFluidEffects) {
        if let Some(sound) = self.registries.fluid_sound(queued.fluid, queued.pickup) {
            self.sounds.push(FakeSound {
                sound: sound.to_owned(),
                at: queued.at,
                source: crate::SoundSource::Blocks,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
        }
        self.game_events.push(FakeGameEvent {
            event: match queued.pickup {
                true => "minecraft:fluid_pickup",
                false => "minecraft:fluid_place",
            }
            .to_owned(),
            at: queued.at,
            context: crate::GameEventContext {
                source_entity: queued.player.map(PlayerRef::entity),
                affected_state: None,
            },
        });
    }
    fn max_stack(&self, resource: &crate::ItemResource) -> u32 {
        match resource.value_id(self, "minecraft:max_stack_size") {
            Some(Tag::Int(size)) if (1..=99).contains(&size) => size as u32,
            None => 1,
            _ => 0,
        }
    }
}
impl Host for FakeHost {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
impl crate::prelude::BlockEntitiesHost for FakeHost {
    fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
        self.level.standing(level, pos)?;
        Some(BlockEntityRef {
            level,
            position: pos,
            generation: self.level.generation(pos),
        })
    }
}
impl crate::prelude::EntitiesHost for FakeHost {
    fn level(&self, dimension: &str) -> Option<LevelRef> {
        let level = self.level.level();
        (crate::content::registry_keys::dimension_id(level.dimension()) == Some(dimension))
            .then_some(level)
    }
    fn entity(&self, id: u32) -> Option<EntityRef> {
        let known = self.players.by_entity(id).is_some() || self.level.entity_at(id).is_some();
        known.then(|| EntityRef::new(WorldEpoch::new(FAKE_EPOCH), id))
    }
}
impl crate::prelude::PlayersHost for FakeHost {
    fn player(&self, uuid: u128) -> Option<PlayerRef> {
        self.players.handle(uuid)
    }
}
impl crate::prelude::ItemsHost for FakeHost {
    fn item_key(&self, id: &crate::Identifier) -> Option<crate::ItemKey> {
        crate::content::registry_keys::item_key_by_identifier(id)
    }
    fn item_default_component(&self, item: crate::ItemKey, component: &str) -> Option<Tag> {
        self.registries
            .default_component(FakeRegistries::resolved_item_id(item)?, component)
    }
    fn max_stack_size(&self, item: crate::ItemKey) -> Option<u32> {
        Some(
            self.registries
                .max_stack_size(FakeRegistries::resolved_item_id(item)?),
        )
    }
    fn max_damage(&self, item: crate::ItemKey) -> Option<u32> {
        let id = FakeRegistries::resolved_item_id(item)?;
        match self
            .registries
            .default_component(id, "minecraft:max_damage")
        {
            Some(Tag::Int(damage)) => u32::try_from(damage).ok(),
            None => Some(0),
            _ => None,
        }
    }
}
impl crate::prelude::TagsHost for FakeHost {
    fn tags(&self) -> &dyn crate::Tags {
        &self.registries
    }
    fn fluid_bucket(&self, fluid: &str) -> Option<crate::ItemKey> {
        let item = self.registries.fluid_bucket_item(fluid)?;
        crate::content::registry_keys::item_key(item)
    }
    fn bucket_fluid(&self, item: crate::ItemKey) -> Option<crate::FluidKey> {
        let id = FakeRegistries::resolved_item_id(item)?;
        let fluid = self.registries.bucket_fluid_id(id)?;
        crate::content::registry_keys::fluid_key(fluid)
    }
    fn fluid_pickup_sound(&self, fluid: &str) -> Option<&'static str> {
        self.registries.fluid_sound(fluid, true)
    }
    fn fluid_empty_sound(&self, fluid: &str) -> Option<&'static str> {
        self.registries.fluid_sound(fluid, false)
    }
}
impl crate::prelude::BlockStatesHost for FakeHost {
    fn fluid_key(&self, id: &str) -> Option<crate::FluidKey> {
        crate::content::registry_keys::fluid_key(id)
    }
}
impl crate::prelude::LevelsHost for FakeHost {
    fn is_loaded(&self, id: &str) -> bool {
        self.registries.is_loaded(id)
    }
}
impl crate::prelude::LivingHost for FakeHost {
    fn living(&self, entity: EntityRef) -> Option<crate::LivingRef> {
        if entity.epoch() != WorldEpoch::new(FAKE_EPOCH) {
            return None;
        }
        let is_living = self.players.by_entity(entity.id()).is_some()
            || self
                .level
                .entity_at(entity.id())
                .is_some_and(|entity| entity.living);
        is_living.then(|| crate::LivingRef::new(entity))
    }
}
crate::impl_host_areas!(
    FakeHost,
    except(
        block_entities,
        block_states,
        entities,
        items,
        levels,
        living,
        mod_state,
        players,
        tags
    )
);

impl ServerHost for FakeHost {
    fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
        Some(BackendMutRef::of(self))
    }
}
impl crate::host::mod_state::ModStateHost for FakeHost {
    fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
        &mut self.attachments
    }
}
impl crate::prelude::ModStateServerHost for FakeHost {
    fn transaction_open(&mut self) -> TransactionSeal {
        self.journal.open((
            self.players.clone(),
            self.level.clone(),
            self.attachments.clone(),
        ))
    }
    fn transaction_close(&mut self, seal: &TransactionSeal, commit: bool) {
        if let Some((players, level, attachments)) = self.journal.close(seal, commit) {
            (self.players, self.level, self.attachments) = (players, level, attachments);
        }
        // The outermost commit plays what waited for it.
        if self.journal.depth() == 0 {
            for queued in std::mem::take(&mut self.level.fluid_effects) {
                self.play_fluid_effects(queued);
            }
        }
    }
    fn transaction_lifecycle(&self) -> crate::TransactionLifecycle {
        // The fake tells the world of nothing at a close, so no close is ever seen running.
        if self.journal.depth() == 0 {
            crate::TransactionLifecycle::None
        } else {
            crate::TransactionLifecycle::Open
        }
    }
    fn transaction_current(&self) -> Option<crate::Transaction> {
        self.journal.current()
    }
    fn transaction_depth(&self, tx: &crate::Transaction) -> Option<u32> {
        self.journal.depth_of(tx)
    }
}
impl crate::prelude::ConfigServerHost for FakeHost {
    fn world_dir(&self) -> Option<PathBuf> {
        self.world_dir.clone()
    }
}
impl crate::prelude::ServicesServerHost for FakeHost {
    fn commands(&mut self) -> &mut dyn Commands {
        &mut self.commands
    }
    fn messages(&self) -> &dyn Messages {
        &self.messages
    }
    fn players(&self) -> &dyn Players {
        &self.players
    }
}
crate::impl_server_host_areas!(FakeHost, except(config, mod_state, services));
impl ClientHost for FakeHost {}
crate::impl_client_host_areas!(FakeHost);

impl Backend for FakeHost {}
impl crate::prelude::LevelsBackend for FakeHost {
    fn level_in_place(&self, level: LevelRef) -> bool {
        level == self.level.level()
    }
    fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<crate::BlockKey> {
        self.level
            .block_at(level, pos)
            .and_then(crate::__private::block_key)
    }
    /// The named block's first state: the fake keeps no properties.
    fn level_block_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<crate::BlockState> {
        let block = crate::prelude::LevelsBackend::level_block(self, level, pos)?;
        Some(crate::BlockStateRecord::new(block, 0).into())
    }
}
impl crate::prelude::BlockEntitiesBackend for FakeHost {
    fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
        let standing = self.level.named(entity)?;
        standing.kind().cloned()
    }
    fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
        let standing = self.level.named(entity)?;
        Some(standing.data.clone())
    }
}
impl crate::prelude::ItemsBackend for FakeHost {
    fn container_kind_amount(&self, at: BlockSide, resource: &crate::ItemResource) -> Option<u64> {
        let Some(items) = self
            .level
            .standing(at.level, at.pos)
            .and_then(|s| s.items.as_ref())
        else {
            return Some(0);
        };
        items
            .slots
            .iter()
            .flatten()
            .filter(|stack| resource.matches(stack))
            .try_fold(0u64, |total, stack| total.checked_add(stack.count() as u64))
    }
    fn container_kind_space(&self, at: BlockSide, resource: &crate::ItemResource) -> Option<u64> {
        let max_stack = self.max_stack(resource);
        let Some(items) = self
            .level
            .standing(at.level, at.pos)
            .and_then(|s| s.items.as_ref())
        else {
            return Some(0);
        };
        (0..items.slots.len()).try_fold(0u64, |total, slot| {
            let room = match &items.slots[slot] {
                Some(held) if resource.matches(held) => {
                    items.capacity(slot, max_stack).saturating_sub(held.count())
                }
                Some(_) => 0,
                None => items.capacity(slot, max_stack),
            };
            total.checked_add(room as u64)
        })
    }
    fn container_listing(
        &self,
        at: BlockSide,
        from: usize,
        limit: usize,
    ) -> Option<Vec<Option<ItemStack>>> {
        let items = self.level.standing(at.level, at.pos)?.items.as_ref()?;
        let limit = limit.min(crate::MAX_STORAGE_PAGE);
        Some(items.slots.iter().skip(from).take(limit).cloned().collect())
    }
    fn container_size(&self, at: BlockSide) -> Option<usize> {
        let items = self.level.standing(at.level, at.pos)?.items.as_ref()?;
        Some(items.slots.len())
    }
    fn container_stack(&self, at: BlockSide, slot: usize) -> Option<ItemStack> {
        let items = self.level.standing(at.level, at.pos)?.items.as_ref()?;
        items.slots.get(slot)?.clone()
    }
    fn container_slot_backing(&self, at: BlockSide, slot: usize) -> Option<crate::StorageSlot> {
        let items = self.level.standing(at.level, at.pos)?.items.as_ref()?;
        (slot < items.slots.len()).then_some(crate::StorageSlot {
            level: at.level,
            pos: at.pos,
            slot,
        })
    }
    fn container_capacity(&self, at: BlockSide, slot: usize, stack: &ItemStack) -> u32 {
        let items = self
            .level
            .standing(at.level, at.pos)
            .and_then(|standing| standing.items.as_ref());
        items.map_or(0, |items| {
            items.capacity(slot, self.max_stack(&crate::ItemResource::of(stack)))
        })
    }
    fn entity_container_size(&self, _: u32) -> Option<usize> {
        None
    }
    fn entity_automation_size(&self, _: u32) -> Option<usize> {
        None
    }
    fn entity_equipment_size(&self, _: u32) -> Option<usize> {
        None
    }
    fn item_bundle_slots(&self, _: &ItemStack) -> Option<Vec<Option<ItemStack>>> {
        None
    }
    fn item_has_enchantment_effect(&self, stack: &ItemStack, effect: &str) -> bool {
        self.registries.has_enchantment_effect(stack, effect)
    }
    fn item_bundle_slots_configured(
        &self,
        _: &ItemStack,
        _: &crate::BundleConfig,
    ) -> Result<Option<Vec<Option<ItemStack>>>, crate::BundleReadError> {
        // The fake registry models declared containers, not game bundle components.
        Ok(None)
    }
    fn item_container_slots(&self, stack: &ItemStack) -> Option<Vec<Option<ItemStack>>> {
        self.registries.container_slots(stack)
    }
}
impl crate::prelude::FluidsEnergyBackend for FakeHost {
    fn fluid_tank_count(&self, at: BlockSide) -> Option<usize> {
        Some(self.level.standing(at.level, at.pos)?.tanks.len())
    }
    fn fluid_tank(&self, at: BlockSide, tank: usize) -> Option<FluidStack> {
        let standing = self.level.standing(at.level, at.pos)?;
        standing.tanks.get(tank)?.held.clone()
    }
    fn fluid_tank_capacity(&self, at: BlockSide, tank: usize, _: &FluidStack) -> u32 {
        let standing = self.level.standing(at.level, at.pos);
        standing
            .and_then(|standing| standing.tanks.get(tank))
            .map_or(0, |tank| tank.capacity)
    }
    fn energy_amount(&self, at: BlockSide) -> Option<u32> {
        let energy = self.level.standing(at.level, at.pos)?.energy.as_ref()?;
        Some(energy.amount)
    }
    fn energy_capacity(&self, at: BlockSide) -> u32 {
        let standing = self.level.standing(at.level, at.pos);
        standing
            .and_then(|standing| standing.energy.as_ref())
            .map_or(0, |energy| energy.capacity)
    }
}
impl crate::prelude::EntitiesBackend for FakeHost {
    fn entity_kind(&self, entity: EntityRef) -> Option<crate::EntityTypeKey> {
        let kind = if self.players.by_entity(entity.id()).is_some() {
            "minecraft:player"
        } else {
            &self.level.entity_at(entity.id())?.kind
        };
        crate::content::registry_keys::resolved_entity_type_key(kind)
    }
    fn entity_level(&self, entity: EntityRef) -> Option<LevelRef> {
        if let Some((_, player)) = self.players.by_entity(entity.id()) {
            return Some(player.level);
        }
        Some(self.level.entity_at(entity.id())?.level)
    }
}
impl crate::prelude::KeysBackend for FakeHost {
    fn entity_type_key_id(&self, key: crate::EntityTypeKey) -> String {
        crate::content::registry_keys::entity_type_key_id(key)
            .expect("fake entity type key belongs to its load")
    }

    fn item_key_id(&self, key: crate::ItemKey) -> String {
        crate::content::registry_keys::item_id(key)
            .expect("fake item key belongs to its load")
            .to_owned()
    }
}
impl crate::prelude::PlayersBackend for FakeHost {
    fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
        Some(self.players.get(player.uuid())?.selected_slot)
    }
    fn player_name(&self, player: PlayerRef) -> Option<String> {
        Some(self.players.get(player.uuid())?.name.clone())
    }
    fn player_level(&self, player: PlayerRef) -> Option<LevelRef> {
        (self.players.handle(player.uuid())? == player).then_some(())?;
        Some(self.players.get(player.uuid())?.level)
    }
    fn player_dimension(&self, player: PlayerRef) -> Option<crate::Identifier> {
        let level = self.player_level(player)?;
        crate::Identifier::parse(level.dimension_id()).ok()
    }
    fn player_has_infinite_materials(&self, player: PlayerRef) -> Option<bool> {
        Some(self.players.get(player.uuid())?.infinite_materials)
    }
    fn player_is_creative(&self, player: PlayerRef) -> Option<bool> {
        Some(self.players.get(player.uuid())?.creative)
    }
    fn player_inventory(&self, player: PlayerRef) -> Option<Vec<ItemStack>> {
        let slots = &self.players.get(player.uuid())?.slots;
        Some(slots.range(0..36).map(|(_, stack)| stack.clone()).collect())
    }
}
crate::impl_backend_areas!(
    FakeHost,
    except(
        block_entities,
        entities,
        fluids_energy,
        items,
        keys,
        levels,
        players
    )
);

impl BackendMut for FakeHost {}
impl crate::prelude::ItemsBackendMut for FakeHost {
    fn container_insert(
        &mut self,
        at: BlockSide,
        slot: usize,
        resource: &crate::ItemResource,
        amount: u32,
        _: &Transaction,
    ) -> Result<Option<ItemStack>, crate::StackWriteError> {
        let max_stack = self.max_stack(resource);
        if max_stack == 0 {
            return Err(crate::StackWriteError::InvalidMaximum);
        }
        let standing = self.level.standing_mut(at.level, at.pos);
        let put = match standing.and_then(|standing| standing.items.as_mut()) {
            Some(items) => items.insert(slot, resource, amount, max_stack),
            None => 0,
        };
        Ok(resource.to_stack(amount - put))
    }
    fn container_extract(
        &mut self,
        at: BlockSide,
        slot: usize,
        max: u32,
        _: &Transaction,
    ) -> Option<ItemStack> {
        let standing = self.level.standing_mut(at.level, at.pos)?;
        standing.items.as_mut()?.extract(slot, max)
    }
    fn container_insert_kind(
        &mut self,
        at: BlockSide,
        resource: &crate::ItemResource,
        amount: u64,
        tx: &Transaction,
    ) -> u64 {
        use crate::prelude::ItemsBackend;
        let size = self.container_size(at).unwrap_or(0);
        let mut left = amount;
        for holding in [true, false] {
            for slot in 0..size {
                if left == 0 {
                    break;
                }
                let held = self.container_stack(at, slot);
                let pick = match &held {
                    Some(held) => holding && resource.matches(held),
                    None => !holding,
                };
                if !pick {
                    continue;
                }
                let ask = left.min(u32::MAX as u64) as u32;
                let rest = self
                    .container_insert(at, slot, resource, ask, tx)
                    .ok()
                    .flatten()
                    .map_or(0, |rest| rest.count());
                left -= (ask - rest) as u64;
            }
        }
        amount - left
    }
    fn container_extract_kind(
        &mut self,
        at: BlockSide,
        resource: &crate::ItemResource,
        amount: u64,
        tx: &Transaction,
    ) -> u64 {
        use crate::prelude::ItemsBackend;
        let mut left = amount;
        for slot in 0..self.container_size(at).unwrap_or(0) {
            if left == 0 {
                break;
            }
            if self
                .container_stack(at, slot)
                .is_some_and(|held| resource.matches(&held))
            {
                let ask = left.min(u32::MAX as u64) as u32;
                left -= self
                    .container_extract(at, slot, ask, tx)
                    .map_or(0, |out| out.count()) as u64;
            }
        }
        amount - left
    }
    fn game_stack(&mut self, place: &ItemPlace) -> Option<ItemStack> {
        let (player, slot) = self.players.place(place)?;
        player.slots.get(&slot).cloned()
    }
    fn game_insert(
        &mut self,
        place: &ItemPlace,
        resource: &crate::ItemResource,
        amount: u32,
        _: &Transaction,
    ) -> Result<u32, crate::StackWriteError> {
        let max_stack = self.max_stack(resource);
        if max_stack == 0 {
            return Err(crate::StackWriteError::InvalidMaximum);
        }
        Ok(match self.players.place(place) {
            Some((player, slot)) => player.insert(slot, resource, amount, max_stack),
            _ => 0,
        })
    }
    fn game_extract(
        &mut self,
        place: &ItemPlace,
        resource: &crate::ItemResource,
        amount: u32,
        _: &Transaction,
    ) -> Result<u32, crate::StackWriteError> {
        Ok(self
            .players
            .place(place)
            .map_or(0, |(player, slot)| player.extract(slot, resource, amount)))
    }
    fn game_edit(
        &mut self,
        place: &ItemPlace,
        resource: &crate::ItemResource,
        _: &Transaction,
    ) -> Result<bool, crate::StackWriteError> {
        let Some((player, slot)) = self.players.place(place) else {
            return Ok(false);
        };
        let Some(held) = player.slots.get_mut(&slot) else {
            return Ok(false);
        };
        if held.item() != resource.item() {
            return Ok(false);
        }
        let Some(updated) = resource.to_stack(held.count()) else {
            return Ok(false);
        };
        *held = updated;
        Ok(true)
    }
    fn notice_place_write(&mut self, _: &ItemPlace, _: &Transaction) {}
}
impl crate::prelude::FluidsEnergyBackendMut for FakeHost {
    fn fluid_tank_insert(
        &mut self,
        at: BlockSide,
        tank: usize,
        fluid: FluidStack,
        _: &Transaction,
    ) -> Option<FluidStack> {
        let standing = self.level.standing_mut(at.level, at.pos);
        match standing.and_then(|standing| standing.tanks.get_mut(tank)) {
            Some(tank) => tank.insert(fluid),
            None => Some(fluid),
        }
    }
    fn fluid_tank_extract(
        &mut self,
        at: BlockSide,
        tank: usize,
        max: u32,
        _: &Transaction,
    ) -> Option<FluidStack> {
        let standing = self.level.standing_mut(at.level, at.pos)?;
        standing.tanks.get_mut(tank)?.extract(max)
    }
    fn energy_insert(&mut self, at: BlockSide, amount: u32, _: &Transaction) -> u32 {
        let standing = self.level.standing_mut(at.level, at.pos);
        standing
            .and_then(|standing| standing.energy.as_mut())
            .map_or(0, |energy| energy.insert(amount))
    }
    fn energy_extract(&mut self, at: BlockSide, amount: u32, _: &Transaction) -> u32 {
        let standing = self.level.standing_mut(at.level, at.pos);
        standing
            .and_then(|standing| standing.energy.as_mut())
            .map_or(0, |energy| energy.extract(amount))
    }
    /// The source block at `pos` ([`FakeLevel::set_block`]), a bucket of it; the fake plays no
    /// sound or game event for it.
    fn level_pickup_fluid(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        _: Option<PlayerRef>,
        tx: &Transaction,
    ) -> Option<FluidStack> {
        if !self.journal.holds(tx) {
            return None;
        }
        let fluid = self.level.take_source(level, pos)?;
        Some(FluidStack::new(fluid, 1000))
    }
    /// A source of `fluid` where nothing is; the fake plays no sound or game event for it.
    fn level_place_fluid(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        fluid: crate::FluidKey,
        _: Option<PlayerRef>,
        _: bool,
        tx: &Transaction,
    ) -> bool {
        self.journal.holds(tx) && self.level.put_source(level, pos, fluid)
    }
    /// Queued with the level for the outermost commit, which plays it as the game does.
    fn level_play_fluid_effects(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        fluid: crate::FluidKey,
        pickup: bool,
        player: Option<PlayerRef>,
        tx: &Transaction,
    ) -> bool {
        let Some(id) = crate::content::registry_keys::fluid_id(fluid) else {
            return false;
        };
        if !self.journal.holds(tx) || level != self.level.level() {
            return false;
        }
        self.level.fluid_effects.push(level::QueuedFluidEffects {
            at: pos.map(|c| f64::from(c) + 0.5),
            fluid: id,
            pickup,
            player,
        });
        true
    }
}
impl crate::prelude::EntitiesBackendMut for FakeHost {
    fn entity_uuid(&mut self, entity: EntityRef) -> Option<u128> {
        if let Some((uuid, _)) = self.players.by_entity(entity.id()) {
            return Some(uuid);
        }
        Some(self.level.entity_at(entity.id())?.uuid)
    }
}
impl crate::prelude::PlayersBackendMut for FakeHost {
    fn player_action_bar(
        &mut self,
        player: PlayerRef,
        line: Text,
    ) -> Result<bool, crate::text::TextFormError> {
        line.validate_depth()?;
        let Some(player) = self.players.get_mut(player.uuid()) else {
            return Ok(false);
        };
        player.action_bar.push(line);
        Ok(true)
    }
}
impl crate::prelude::LevelsBackendMut for FakeHost {
    fn level_play_sound(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: crate::SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        self.level_play_sound_except(level, sound, at, source, volume, pitch, None)
    }
    fn level_play_sound_except(
        &mut self,
        level: LevelRef,
        sound: &str,
        at: [f64; 3],
        source: crate::SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
    ) -> bool {
        if level != self.level.level() {
            return false;
        }
        if let Some(player) = except
            && crate::host::players::PlayersHost::player(self, player.uuid()) != Some(player)
        {
            return false;
        }
        self.sounds.push(FakeSound {
            sound: sound.to_owned(),
            at,
            source,
            volume,
            pitch,
            except,
        });
        true
    }
    fn level_game_event(
        &mut self,
        level: LevelRef,
        event: &str,
        at: [f64; 3],
        context: crate::GameEventContext,
    ) -> bool {
        if level != self.level.level() {
            return false;
        }
        self.game_events.push(FakeGameEvent {
            event: event.to_owned(),
            at,
            context,
        });
        true
    }
}
impl FakeHost {
    fn write_block_entity_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
        replace: bool,
    ) -> Result<bool, BlockEntityError> {
        let standing = self
            .level
            .named_mut(entity)
            .ok_or(BlockEntityError::Stale)?;
        Ok(standing.write_data(data, replace))
    }
}
/// The data writes. A quiet write is the same here: the fake has no clients to update.
impl crate::prelude::BlockEntitiesBackendMut for FakeHost {
    fn block_entity_merge_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, false)
    }
    fn block_entity_replace_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, true)
    }
    fn block_entity_merge_data_quiet(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, false)
    }
    fn block_entity_replace_data_quiet(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, true)
    }
}
crate::impl_backend_mut_areas!(
    FakeHost,
    except(
        block_entities,
        entities,
        fluids_energy,
        items,
        levels,
        players
    )
);

impl crate::prelude::LevelsClientBackend for FakeHost {}
impl crate::prelude::PlayersClientBackend for FakeHost {}

/// Scope the controller lookup rows prepared by the API-owned registration fixture.
// hidden: API-owned test setup uses this vocabulary fixture, not mod authoring code.
#[doc(hidden)]
pub fn with_controller_tables<R>(
    controllers: Vec<crate::__private::parts_installation::ControllerInfoInput>,
    poses: Vec<crate::__private::parts_installation::PoseInfoInput>,
    f: impl FnOnce() -> R,
) -> R {
    let controllers = controllers.into_iter().map(ControllerInfo::from).collect();
    let _poses = crate::client::arm_pose::test_table(poses.into_iter().map(Into::into).collect());
    let _controllers = RestoreControllers(TEST_CONTROLLERS.replace(Some(controllers)));
    f()
}

// no wire: read-only in-process phase fixture metadata.
#[derive(Default)]
// hidden: API-owned test setup uses this vocabulary fixture, not mod authoring code.
#[doc(hidden)]
// exhaustive: the platform or fixture constructs this process-local record as a complete unit.
pub struct TestReader {
    pub registries: std::collections::BTreeMap<String, std::sync::Arc<[String]>>,
    pub tags: std::sync::Arc<[(String, std::sync::Arc<[String]>)]>,
}
impl crate::LoadReader for TestReader {
    fn registry(&self, name: &str) -> Option<std::sync::Arc<[String]>> {
        self.registries.get(name).cloned()
    }
    fn fluid_tags(&self) -> std::sync::Arc<[(String, std::sync::Arc<[String]>)]> {
        self.tags.clone()
    }
    fn setting(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}
impl crate::LoopReader for TestReader {
    fn registry(&self, name: &str) -> Option<std::sync::Arc<[String]>> {
        self.registries.get(name).cloned()
    }
    fn setting(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
#[path = "testing/block_entity_data_tests.rs"]
mod block_entity_data_tests;
#[cfg(test)]
#[path = "testing/handle_level_tests.rs"]
mod handle_level_tests;

#[cfg(test)]
mod body_yaw_tick_rate_tests {
    use crate::{
        ClientHost, DimensionKey, EntityRef, Host, LevelReadError, LevelRef, LevelWriteError,
        ServerHost, WorldEpoch,
    };

    struct NoBackendHost;
    impl Host for NoBackendHost {}
    crate::impl_host_areas!(NoBackendHost);
    impl ServerHost for NoBackendHost {}
    crate::impl_server_host_areas!(NoBackendHost);
    impl ClientHost for NoBackendHost {}
    crate::impl_client_host_areas!(NoBackendHost);

    #[test]
    fn body_yaw_and_tick_rate_refuse_without_backend() {
        let mut host = NoBackendHost;
        let epoch = WorldEpoch::new(1);
        let entity = EntityRef::new(epoch, 7);
        let player = crate::__private::game::player_ref(entity, 42);
        let level = LevelRef::new(epoch, DimensionKey(0));
        assert_eq!(
            entity.set_body_yaw(&mut host, 45.0),
            Err(LevelWriteError::Unavailable)
        );
        assert_eq!(
            player.set_body_yaw(&mut host, 45.0),
            Err(LevelWriteError::Unavailable)
        );
        assert_eq!(level.tick_rate(&host), Err(LevelReadError::Unavailable));
    }
}

#[cfg(test)]
mod config_tests {
    use super::FakeHost;
    use crate::ServerHost;
    use std::path::PathBuf;

    #[test]
    fn fake_host_returns_configured_world_dir_without_creating_files() {
        let mut host = FakeHost::new();
        let server: &dyn ServerHost = &host;
        assert_eq!(server.world_dir(), None);

        let absent = std::env::temp_dir().join(format!(
            "horizon-fake-host-world-dir-{}-nonexistent",
            std::process::id()
        ));
        assert!(
            !absent.exists(),
            "test path should not exist before setting world_dir: {}",
            absent.display()
        );

        host.world_dir = Some(absent.clone());
        let server: &dyn ServerHost = &host;
        assert_eq!(server.world_dir(), Some(PathBuf::from(&absent)));
        assert!(
            !absent.exists(),
            "FakeHost::world_dir must not create files or directories on disk"
        );
    }

    #[test]
    fn fake_host_other_config_server_methods_still_panic() {
        let host = FakeHost::new();
        let server: &dyn ServerHost = &host;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = server.entity_range_percent();
        }));
        assert!(panic.is_err());
    }
}
