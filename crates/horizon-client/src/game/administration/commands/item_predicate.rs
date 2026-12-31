//! Thin `Game` adapter over [`horizon_gameplay::commands::item_predicate`].

use super::Game;
use horizon_client::{command::args::ItemInput, items::ItemStack};
use horizon_gameplay::commands::item_predicate::{
    PredicateEnv, StackPredicate as GameplayStackPredicate, component_present_in, stack_matches_in,
};

/// Evaluate `ItemPredicateArgument` on a live `ItemStack`.
pub(super) fn stack_matches(game: &Game<'_>, predicate: &ItemInput, stack: &ItemStack) -> bool {
    let lookup = |reg: &str, tag: &str| game.tag_entries(reg, tag);
    let env = PredicateEnv::new(game.items(), &game.ui.registries, &lookup);
    stack_matches_in(&env, predicate, stack)
}

pub(super) fn stack_component_present(game: &Game<'_>, stack: &ItemStack, id: &str) -> bool {
    let lookup = |reg: &str, tag: &str| game.tag_entries(reg, tag);
    let env = PredicateEnv::new(game.items(), &game.ui.registries, &lookup);
    component_present_in(&env, stack, id)
}

/// One inventory scan or items condition. Only syntax is reusable. The tag
/// resolver, effective components and match result belong to the current stack.
pub(super) struct StackPredicate<'a>(GameplayStackPredicate<'a>);

impl<'a> StackPredicate<'a> {
    pub(super) fn new(input: &'a ItemInput) -> Self {
        Self(GameplayStackPredicate::new(input))
    }

    pub(super) fn matches(&self, game: &Game<'_>, stack: &ItemStack) -> bool {
        let lookup = |reg: &str, tag: &str| game.tag_entries(reg, tag);
        let env = PredicateEnv::new(game.items(), &game.ui.registries, &lookup);
        self.0.matches_in(&env, stack)
    }
}
