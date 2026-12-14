//! Item creation events at the final world-facing output of a loot or recipe.
use super::{Dim, Game, GameLevel, lan::LanHost};
use horizon_client::{
    items::{ItemStack, Items},
    lan::provenance::{ProvenanceHost, dimension_id, player_actor},
};
use horizon_core::provenance::{Actor, Location, MintSource, Minted, StackId};

pub(super) struct MintHost<'a> {
    // The server's one host, shared with its regions: locked per mint, never held across
    // the caller's work (a loot roll mints slot by slot).
    host: std::sync::Arc<std::sync::Mutex<ProvenanceHost>>,
    tick: u64,
    dim: u32,
    _borrow: std::marker::PhantomData<&'a ()>,
}

impl<'a> MintHost<'a> {
    pub(super) fn new(lan: Option<&'a LanHost>, dim: Dim) -> Option<Self> {
        let hub = &lan?.hub;
        Some(Self {
            host: hub.provenance_shared()?,
            tick: hub.ticks,
            dim: dimension_id(dim.id()),
            _borrow: std::marker::PhantomData,
        })
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, ProvenanceHost> {
        self.host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn prepare(
        &self,
        items: &Items,
        stack: &mut ItemStack,
        source: MintSource,
        actor: Actor,
        at: Location,
        count: Option<u32>,
    ) -> Option<Minted> {
        let event = Minted {
            tick: self.tick,
            id: StackId::NONE,
            item: stack.item.clone(),
            count: count.unwrap_or(stack.count),
            source,
            actor,
            at,
        };
        self.locked()
            .prepare_mint(stack, stack.max_stack_size(items), event, count.is_none())
    }

    fn send(
        &self,
        items: &Items,
        stack: &mut ItemStack,
        source: MintSource,
        actor: Actor,
        at: Location,
        count: Option<u32>,
    ) {
        if let Some(event) = self.prepare(items, stack, source, actor, at, count) {
            self.locked().report_mint(&event);
        }
    }

    pub(super) fn block(&self, pos: [i32; 3], slot: u16) -> Location {
        Location::Block {
            dim: self.dim,
            pos,
            slot,
        }
    }

    pub(super) fn furnace_result(
        &self,
        items: &Items,
        stack: &mut ItemStack,
        pos: [i32; 3],
        before: u32,
    ) {
        let count = (before != 0).then(|| stack.count - before);
        self.send(
            items,
            stack,
            MintSource::Smelt,
            Actor::Server,
            self.block(pos, 2),
            count,
        );
    }

    pub(super) fn loot_stack(
        &self,
        items: &Items,
        stack: &mut ItemStack,
        actor: Actor,
        pos: [i32; 3],
        slot: u16,
    ) {
        self.send(
            items,
            stack,
            MintSource::LootChest,
            actor,
            self.block(pos, slot),
            None,
        );
    }

    pub(super) fn loot_slots(
        &self,
        items: &Items,
        slots: &mut [Option<ItemStack>],
        actor: Actor,
        pos: [i32; 3],
    ) {
        for (slot, stack) in slots.iter_mut().enumerate() {
            if let Some(stack) = stack {
                self.loot_stack(items, stack, actor, pos, slot as u16);
            }
        }
    }
}

impl Game<'_> {
    pub(super) fn provenance_on(&self) -> bool {
        self.lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
    }

    pub(super) fn provenance_player_actor(&self, player: Option<u128>) -> Actor {
        player.map_or(Actor::Server, |uuid| {
            if self.lan_acting_uuid == Some(uuid) {
                return Actor::Player {
                    uuid,
                    creative: self.creative,
                    op: self.lan_acting_permission.unwrap_or(0),
                };
            }
            self.lan
                .as_ref()
                .and_then(|host| host.hub.online_players().find(|g| g.uuid == uuid))
                .map_or(
                    Actor::Player {
                        uuid,
                        creative: false,
                        op: 0,
                    },
                    player_actor,
                )
        })
    }

    pub(super) fn provenance_minted<'s>(
        &self,
        stacks: impl IntoIterator<Item = &'s mut ItemStack>,
        source: MintSource,
        actor: Actor,
        at: [i32; 3],
    ) {
        let Some(mint) = MintHost::new(self.lan.as_ref(), self.dim) else {
            return;
        };
        let items = world_items!(self);
        for stack in stacks {
            mint.send(items, stack, source, actor, mint.block(at, u16::MAX), None);
        }
    }

    pub(super) fn provenance_minted_count_by(
        &self,
        stack: &mut ItemStack,
        count: u32,
        source: MintSource,
        actor: Actor,
        pos: [i32; 3],
    ) {
        if let Some(mint) = MintHost::new(self.lan.as_ref(), self.dim) {
            mint.send(
                world_items!(self),
                stack,
                source,
                actor,
                mint.block(pos, u16::MAX),
                Some(count),
            );
        }
    }
}

impl GameLevel<'_> {
    pub(super) fn provenance_loot_slots(&self, slots: &mut [Option<ItemStack>], pos: [i32; 3]) {
        if let Some(mint) = &self.provenance_mint {
            mint.loot_slots(self.items, slots, Actor::Server, pos);
        }
    }
}
