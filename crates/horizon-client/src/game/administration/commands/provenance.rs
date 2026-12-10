use super::Game;
use horizon_core::provenance::{Actor, Location, MintSource, Minted, StackId};

fn clear_copied_ids(stack: &mut horizon_client::items::ItemStack) {
    stack.stack_id = StackId::NONE;
    // Components are shared between clones: copied out only for a stack that holds stacks.
    let nested = stack
        .extra
        .as_deref()
        .is_some_and(|d| !d.container.is_empty() || !d.bundle_contents.is_empty());
    if nested && let Some(data) = stack.extra.as_mut().map(std::sync::Arc::make_mut) {
        for (_, child) in &mut data.container {
            clear_copied_ids(child);
        }
        for child in &mut data.bundle_contents {
            clear_copied_ids(child);
        }
    }
}

impl Game<'_> {
    pub(super) fn command_mint_actor(&self) -> Actor {
        Actor::Command {
            by: self.lan_acting_uuid,
        }
    }

    pub(super) fn prepare_command_mint(
        &self,
        stack: &mut horizon_client::items::ItemStack,
        at: [i32; 3],
        count: Option<u32>,
    ) -> Option<Minted> {
        let mint = crate::game::provenance_mint::MintHost::new(self.lan.as_ref(), self.dim)?;
        if count.is_none() {
            clear_copied_ids(stack);
        }
        let actor = self.command_mint_actor();
        mint.prepare(
            world_items!(self),
            stack,
            MintSource::Command,
            actor,
            Location::Block {
                dim: horizon_client::lan::provenance::dimension_id(self.dim.id()),
                pos: at,
                slot: u16::MAX,
            },
            count,
        )
    }

    pub(super) fn report_command_mint(&self, minted: Option<Minted>) {
        if let Some(minted) = minted
            && let Some(sink) = self.lan.as_ref().and_then(|host| host.hub.provenance())
        {
            sink.minted(&minted);
        }
    }
}
