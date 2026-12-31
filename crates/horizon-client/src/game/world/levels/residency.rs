impl Game<'_> {
    /// `EntityGetter.isUnobstructed`: non-player bodies in either the active or a parked
    /// level. A discard hides the body before its list is swept, including in a transaction.
    pub(super) fn level_building_blocker_boxes(
        &self,
        dim: Dim,
    ) -> Option<impl Iterator<Item = Aabb> + '_> {
        macro_rules! lists {
            ($level:ident) => {
                (
                    &$level.carts,
                    &$level.mobs,
                    &$level.armor_stands,
                    &$level.boats,
                    &$level.crystals,
                    &$level.tnts,
                    &$level.falling,
                )
            };
        }
        let (carts, mobs, stands, boats, crystals, tnts, falling) = if dim == self.dim {
            lists!(self)
        } else {
            let parked = self.levels.parked.get(&dim)?;
            lists!(parked)
        };
        let visible = move |target| self.resident_source_target_visible(dim.key(), target);
        Some(
            carts
                .iter()
                .filter(move |c| visible(Target::Cart(c.id)))
                .map(minecarts::Minecart::bounds)
                .chain(mobs.iter().filter(|m| !m.removed).map(Mob::bounds))
                .chain(
                    stands
                        .iter()
                        .filter(move |s| !s.marker && visible(Target::Stand(s.id)))
                        .map(|s| s.bounds()),
                )
                .chain(
                    boats
                        .iter()
                        .filter(move |b| visible(Target::Boat(b.id)))
                        .map(boats::Boat::bounds),
                )
                .chain(
                    crystals
                        .iter()
                        .filter(move |c| visible(Target::Crystal(c.id)))
                        .map(dragon::Crystal::bounds),
                )
                .chain(
                    tnts.iter()
                        .filter(move |t| visible(Target::Tnt(t.id)))
                        .map(tnt::PrimedTnt::bounds),
                )
                .chain(
                    falling
                        .iter()
                        .filter(move |f| visible(Target::Falling(f.id)))
                        .map(|f| horizon_client::falling_block::bounds(f.position)),
                ),
        )
    }

    /// Resolve through the exact owner, never by trying dimension swaps.
    pub(super) fn locate_server_resident_owner(
        &self,
        at: Location,
    ) -> Option<SourceEntity<(Target, bool)>> {
        if matches!(
            at.owner.kind,
            horizon_client::join_seq::residency::Kind::Player
                | horizon_client::join_seq::residency::Kind::Hook
        ) {
            return self.locate_specialized_resident_owner(at);
        }
        if at.owner.dimension == self.dim.key() {
            // An open transaction's removal reads as gone already.
            return self.locate_resident_owner(at).map(|mut source| {
                source.value.1 &= !self.removal_pending(&source.value.0);
                source
            });
        }
        let dim = match at.owner.dimension {
            DimensionKey::OVERWORLD => Dim::Overworld,
            DimensionKey::NETHER => Dim::Nether,
            DimensionKey::END => Dim::End,
            key => Dim::Extra(key),
        };
        // The transactions stay with the game when a level is parked: its pending removals too.
        self.levels
            .parked
            .get(&dim)?
            .locate_resident_owner(at)
            .map(|mut source| {
                source.value.1 &= !self.removal_pending_in(dim, &source.value.0);
                source
            })
    }

    /// Whether `target` counts as removed in the level in place: a mod removed it, or an open
    /// transaction did and its root commit has not run the removal yet.
    pub(in crate::game) fn target_removed(&self, target: &Target) -> bool {
        // The selector's candidate walk asks this of every entity in the
        // level; with nothing removed or removing, every answer is false
        // and no set is hashed.
        if self.persist.removals.is_empty()
            && self.persist.destroying_vehicles.is_empty()
            && self.no_removal_pending()
        {
            return false;
        }
        self.persist.removals.contains(target)
            || self.persist.destroying_vehicles.contains(target)
            || self.removal_pending(target)
    }

    pub(in crate::game) fn resident_source_target_visible(
        &self,
        dimension: DimensionKey,
        target: Target,
    ) -> bool {
        let player = match target {
            Target::Guest(conn) => Some(conn),
            Target::Player => self.lan_acting,
            _ => None,
        };
        if player
            .and_then(|conn| self.command_guest(conn))
            .is_some_and(|guest| !guest.body_present())
        {
            return false;
        }
        if dimension == self.dim.key() {
            return !self.target_removed(&target);
        }
        let dim = match dimension {
            DimensionKey::OVERWORLD => Dim::Overworld,
            DimensionKey::NETHER => Dim::Nether,
            DimensionKey::END => Dim::End,
            key => Dim::Extra(key),
        };
        self.levels.parked.get(&dim).is_none_or(|parked| {
            !parked.persist.removals.contains(&target)
                && !parked.persist.destroying_vehicles.contains(&target)
                && !self.removal_pending_in(dim, &target)
        })
    }

    /// Visit exactly the actual physical lifetime slot. Resolution releases the
    /// table and its journal before lending storage; no lift, swap or replacement
    /// occurs, including when the visitor unwinds. Logical visibility is a caller
    /// policy, just as for the underlying owner resolver. The visitor must not
    /// call entity lookup or recursively enter this seam.
    pub(super) fn with_resident_slot<R>(
        &mut self,
        dimension: &mod_api::DimensionKey,
        id: std::num::NonZeroU32,
        visit: impl FnOnce(&mut horizon_mod_runtime::attachments::AttachmentLifetime) -> R,
    ) -> super::entity_residency::SlotAccess<R> {
        use super::entity_residency::SlotAccess;
        let resolved = {
            self.resident_entities
                .table
                .borrow_mut()
                .entity_lookup(dimension, id.get(), |at| {
                    self.locate_server_resident_owner(at)
                })
        };
        let location = match resolved {
            EntityLookup::Found { location, .. } => location,
            EntityLookup::Taken => return SlotAccess::Taken,
            EntityLookup::Missing => return SlotAccess::Missing,
        };
        debug_assert!(self.resident_entities.table.try_borrow_mut().is_ok());
        if matches!(
            location.owner.kind,
            horizon_client::join_seq::residency::Kind::Player
                | horizon_client::join_seq::residency::Kind::Hook
        ) {
            if *dimension != self.dim.key() {
                let dim = match *dimension {
                    DimensionKey::OVERWORLD => Dim::Overworld,
                    DimensionKey::NETHER => Dim::Nether,
                    DimensionKey::END => Dim::End,
                    key => Dim::Extra(key),
                };
                if !self.levels.parked.contains_key(&dim) {
                    return SlotAccess::Missing;
                }
            }
            return self.with_specialized_resident_slot(location, visit);
        }
        if *dimension == self.dim.key() {
            self.with_resident_owner_slot(location, visit)
        } else {
            let dim = match *dimension {
                mod_api::DimensionKey::OVERWORLD => Dim::Overworld,
                mod_api::DimensionKey::NETHER => Dim::Nether,
                mod_api::DimensionKey::END => Dim::End,
                key => Dim::Extra(key),
            };
            self.levels
                .parked
                .get_mut(&dim)
                .map_or(SlotAccess::Missing, |parked| {
                    parked.with_resident_owner_slot(location, visit)
                })
        }
    }

    pub(in crate::game) fn server_resident_entity(&self, id: u32) -> EntityLookup<Target> {
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| self.locate_server_resident_owner(at));
        match found {
            EntityLookup::Found {
                location,
                value: (value, true),
            } => EntityLookup::Found { location, value },
            EntityLookup::Found {
                value: (_, false), ..
            }
            | EntityLookup::Missing => EntityLookup::Missing,
            EntityLookup::Taken => EntityLookup::Taken,
        }
    }
    /// Find the canonical level without swapping or probing physical families.
    pub(super) fn resident_target_dimension(&self, target: Target) -> Option<Dim> {
        let id = self.resident_target_id(target)?;
        let found = match self.server_resident_entity(id) {
            EntityLookup::Found { location, value }
                if value == target
                    || matches!(
                        (value, target),
                        (Target::Player, Target::Guest(_)) | (Target::Guest(_), Target::Player)
                    ) =>
            {
                location
            }
            _ => return None,
        };
        Some(match found.owner.dimension {
            DimensionKey::OVERWORLD => Dim::Overworld,
            DimensionKey::NETHER => Dim::Nether,
            DimensionKey::END => Dim::End,
            key => Dim::Extra(key),
        })
    }

    /// A new epoch invalidates every old producer before rebinding retained levels.
    pub(super) fn reset_entity_residency(&mut self) {
        let table = self.resident_entities.table.get_mut();
        table.reset();
        let journal = table.producer();
        self.bind_resident_owners(&journal, self.dim.key(), self.is_logical_server());
        self.bind_specialized_resident_owners(&journal);
        for (dim, parked) in &mut self.levels.parked {
            parked.bind_resident_owners(&journal, dim.key(), true);
        }
    }

    /// Entity IDs in parked dimensions that may still be referenced by cross-dimension
    /// maps on `Game` (`died`, `love_cause`, `last_hurt_by_player`, `stand_states`).
    pub(super) fn parked_live_entity_ids(&self) -> HashSet<u32> {
        use super::entity::Entity;
        let mut alive = HashSet::new();
        for parked in self.levels.parked.values() {
            alive.extend(parked.mobs.iter().filter(|m| !m.removed).map(|m| m.id));
            alive.extend(
                parked
                    .armor_stands
                    .iter()
                    .filter(|a| !a.is_removed())
                    .map(|a| a.id),
            );
            alive.extend(parked.dragon.iter().map(|d| d.id));
            alive.extend(parked.persist.off_level.keys().copied());
        }
        alive
    }
}

impl Game<'_> {
    /// Rebind an already-bound transferred entity's attachment map into `dim`'s
    /// attachment index on this game, retiring its previous registration.
    pub(super) fn rebind_transferred_entity_in(
        &mut self,
        dim: Dim,
        epoch: mod_api::WorldEpoch,
        id: u32,
        entity: &mut impl horizon_mod_runtime::attachments::HasAttachmentLifetime,
    ) {
        let slot = entity.attachment_lifetime();
        if !slot.is_bound() {
            return;
        }
        let Some(map) = self.entity_attachments.get_mut(&id) else {
            return;
        };
        slot.bind(
            map,
            self.attachment_indexes.entry(dim).or_default(),
            mod_api::AttachmentHolder::Entity(mod_api::EntityRef::new(epoch, id)),
        );
    }

    /// Rebind only an already-owning transfer, before installing it in this level.
    /// Memory still belongs to the parked source until the caller moves it.
    pub(super) fn rebind_transferred_entity(
        &mut self,
        id: u32,
        entity: &mut impl horizon_mod_runtime::attachments::HasAttachmentLifetime,
    ) {
        let Some(level) = self.level(self.dim.id()) else {
            return;
        };
        self.rebind_transferred_entity_in(self.dim, level.epoch(), id, entity);
    }
}
