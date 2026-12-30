//! The mods' declared fluid reactions (`crate::fluid_interactions`), resolved against the block
//! table and looked up by a fluid as it settles or flows down.
use super::{Behaviours, classes::Class, fluids::source_of};
use crate::{
    fluid::{FluidKind, FluidState},
    fluid_interactions::{FluidContact, FluidInteraction, FluidNeighbour},
    registry::BlockStateId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Neighbour {
    Fluid(FluidKind),
    Block(super::BlockId),
}

#[derive(Clone, Copy, Debug)]
struct Rule {
    source: FluidKind,
    contact: FluidContact,
    with: Neighbour,
    still: BlockStateId,
    flowing: BlockStateId,
}

/// Empty without mods, which is all a vanilla game ever asks.
#[derive(Debug, Default)]
pub(super) struct FluidInteractions(Vec<Rule>);

impl FluidInteractions {
    /// Leaves out, with a warning, a rule naming what isn't in the game: a mod may name another
    /// mod's fluid that is not installed. No result is a fluid block, so a reaction never sets
    /// off another in the cell it changed.
    pub(super) fn resolve(b: &Behaviours, declared: &[FluidInteraction]) -> Self {
        let fluid = |id: &str| {
            FluidKind::from_name(id)
                .filter(|&kind| kind != FluidKind::Empty && source_of(kind) == kind)
                .ok_or_else(|| format!("no fluid {id}"))
        };
        let block = |id: &str| {
            let block = b
                .table
                .block_by_name(id)
                .ok_or_else(|| format!("no block {id}"))?;
            if b.block_data(block).is(Class::Liquid) {
                return Err(format!("block {id} is a fluid"));
            }
            Ok(block)
        };
        let resolve = |rule: &FluidInteraction| {
            let still = b.default_of(block(&rule.result)?);
            Ok::<_, String>(Rule {
                source: fluid(&rule.source)?,
                contact: rule.contact,
                with: match &rule.with {
                    FluidNeighbour::Fluid(id) => Neighbour::Fluid(fluid(id)?),
                    FluidNeighbour::Block(id) => Neighbour::Block(block(id)?),
                },
                still,
                flowing: match &rule.flowing_result {
                    Some(id) => b.default_of(block(id)?),
                    None => still,
                },
            })
        };
        Self(
            declared
                .iter()
                .filter_map(|rule| {
                    resolve(rule)
                        .map_err(|e| {
                            log::warn!(
                                "Horizon: fluid interaction of {} left out: {e}",
                                rule.source
                            )
                        })
                        .ok()
                })
                .collect(),
        )
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn find(
        &self,
        source: FluidState,
        contact: FluidContact,
        with: Neighbour,
    ) -> Option<BlockStateId> {
        self.0
            .iter()
            .find(|rule| {
                rule.source.same_family(source.kind())
                    && rule.contact == contact
                    && match (rule.with, with) {
                        (Neighbour::Fluid(a), Neighbour::Fluid(b)) => a.same_family(b),
                        (a, b) => a == b,
                    }
            })
            .map(|rule| match source.is_source() {
                true => rule.still,
                false => rule.flowing,
            })
    }

    /// What `source` makes of the fluid `with`.
    pub(super) fn with_fluid(
        &self,
        source: FluidState,
        contact: FluidContact,
        with: FluidKind,
    ) -> Option<BlockStateId> {
        self.find(source, contact, Neighbour::Fluid(with))
    }

    /// What `source` makes of the block `with`.
    pub(super) fn with_block(
        &self,
        source: FluidState,
        contact: FluidContact,
        with: super::BlockId,
    ) -> Option<BlockStateId> {
        self.find(source, contact, Neighbour::Block(with))
    }
}
