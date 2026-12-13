use std::cell::Cell;

use super::*;

thread_local! {
    static PISTON_PUSH_REACTION_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct PistonPushReactionGuard;

impl PistonPushReactionGuard {
    fn enter() -> Option<Self> {
        if PISTON_PUSH_REACTION_ACTIVE.with(|active| active.get()) {
            return None;
        }
        PISTON_PUSH_REACTION_ACTIVE.with(|active| active.set(true));
        Some(Self)
    }
}

impl Drop for PistonPushReactionGuard {
    fn drop(&mut self) {
        PISTON_PUSH_REACTION_ACTIVE.with(|active| active.set(false));
    }
}

impl Game<'_> {
    pub(in crate::game) fn piston_push_reaction_active() -> bool {
        PISTON_PUSH_REACTION_ACTIVE.with(|active| active.get())
    }

    #[cfg(test)]
    pub(in crate::game) fn enter_piston_push_reaction_guard() -> Option<impl Drop> {
        PistonPushReactionGuard::enter()
    }

    // See arismoko/horizon#3242: fold with resolve_block_paths when it lands
    pub(in crate::game) fn resolve_piston_reactions(&self) {
        let asked = mod_api::__private::has_scoped_hook(mod_api::HookId::PistonPushReaction);
        self.res.behaviours().resolve_piston_reactions(|state| {
            if !asked {
                return None;
            }
            let mut reaction = None;
            Self::native_piston_push_reaction(state, &mut reaction);
            reaction
                .as_ref()
                .map(|value| crate::game::api_values::push_reaction(value).1)
        });
    }
}

impl Game<'_> {
    /// Pure state-only callback, with no game receiver or Host.
    pub(in crate::game) fn native_piston_push_reaction(
        state: BlockStateId,
        reaction: &mut Option<mod_api::PushReaction>,
    ) {
        let Some(_guard) = PistonPushReactionGuard::enter() else {
            return;
        };
        Self::fire_piston_push_reaction(state, reaction);
    }
}
