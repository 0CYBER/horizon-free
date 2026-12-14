//! Level-scoped block-tag sets (fire sources and golem heads) are resolved when a
//! `World` receives its dimension facts or new tags.
use super::*;
use horizon_world::level::data::BlockSet;

impl Game<'_> {
    /// World data-pack reloads rebuild `Items.block_tags`, not the shared `Behaviours`
    /// tables. Both server and client therefore resolve from the items snapshot they play
    /// with, translating block names through the shared state table only at resolution.
    fn resolve_block_tag(&self, tag: &str) -> Arc<BlockSet> {
        let name = tag.strip_prefix('#').unwrap_or(tag);
        let mut set = BlockSet::default();
        if let Some(members) = self.items().block_tags.get(name) {
            for member in members {
                if let Some(block) = self.res.behaviours().table.block_by_name(member) {
                    set.insert(block);
                }
            }
        }
        Arc::new(set)
    }

    pub(super) fn resolve_level_infiniburn(
        &self,
        facts: &horizon_world::dimension_type::DimensionFacts,
    ) -> Arc<BlockSet> {
        self.resolve_block_tag(&facts.infiniburn)
    }

    pub(super) fn resolve_golem_heads(&self) -> Arc<BlockSet> {
        self.resolve_block_tag(super::golems::GOLEM_HEADS_TAG)
    }

    pub(super) fn refresh_infiniburn(&mut self) {
        let golem_heads = self.resolve_golem_heads();
        self.world.infiniburn = Some(self.resolve_level_infiniburn(self.dimension_type()));
        self.world.golem_heads = Some(Arc::clone(&golem_heads));
        let parked: Vec<_> = self
            .levels
            .parked
            .keys()
            .copied()
            .map(|dim| {
                (
                    dim,
                    self.resolve_level_infiniburn(self.dimension_type_of(dim)),
                )
            })
            .collect();
        for (dim, set) in parked {
            let world = &mut self.levels.parked.get_mut(&dim).unwrap().world;
            world.infiniburn = Some(set);
            world.golem_heads = Some(Arc::clone(&golem_heads));
        }
    }

    /// An opened world's level becomes current: its `World` was installed after the tables
    /// were built, so its fire sources resolve now, against the tags just installed.
    pub(in crate::game) fn enter_opened_dim(&mut self, dim: Dim) {
        self.dim = dim;
        self.refresh_infiniburn();
    }

    /// The new remote World and its connection's dimension facts are now both installed.
    pub(super) fn finish_remote_level(&mut self) {
        self.refresh_infiniburn();
        self.apply_settings();
    }
}
