// Included in commands/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// EntitySelector.findEntities.
    pub(super) fn select(&mut self, s: &Selector) -> Vec<Target> {
        let mut found = self.select_all(s);
        if let Some(reach) = self.exec.reach.as_ref()
            && reach.selectors.contains(s)
        {
            let guests = self.lan.as_ref().map(|host| &host.hub.guests);
            found.retain(|t| match *t {
                Target::Guest(conn) => (guests.into_iter().flatten())
                    .any(|g| g.conn == conn && reach.players.contains(&g.uuid)),
                _ => reach.entities,
            });
        }
        found
    }

    fn select_all(&mut self, s: &Selector) -> Vec<Target> {
        // Picked among every region's players (region_scatter.rs): the ones of them this game holds.
        if let Some(uuids) = self.pinned(s) {
            return uuids
                .into_iter()
                .filter_map(|u| self.target_by_uuid(u))
                .collect();
        }
        if let Some(name) = &s.player_name {
            return self.player_named(name).into_iter().collect();
        }
        if let Some(uuid) = s.uuid {
            // `Level.getEntity`: a dead player's removed body is in no level.
            // (EntityArgument.parse refuses a UUID in a players-only argument.)
            return self
                .target_in_loaded_levels(uuid)
                .filter(|&t| !self.player_body_removed(t))
                .into_iter()
                .collect();
        }
        let origin = {
            let p = self.source_position();
            [
                s.pos[0].unwrap_or(p[0]),
                s.pos[1].unwrap_or(p[1]),
                s.pos[2].unwrap_or(p[2]),
            ]
        };
        let mut source_candidates: Vec<Target> = Vec::new();
        match (s.kind, self.command_source) {
            // @s: the executing entity (none for a server source).
            ('s', Some(source)) => source_candidates.extend(source.entity),
            ('s', None) => source_candidates.extend(self.source_entity()),
            // A guest in place is among the players, in join order.
            _ if self.player.is_some() && self.lan_acting.is_none() => {
                source_candidates.push(Target::Player);
            }
            _ => {}
        }
        if s.kind != 's' {
            source_candidates.extend(self.player_candidates(s));
        }
        // `@s` tests the source's entity alone, in whatever level it is: `execute as` keeps
        // the source's level and may name an entity of another.
        let source_dim = match (s.kind, source_candidates.first()) {
            ('s', Some(&t)) if self.target_position(t).is_none() => {
                self.resident_target_dimension(t).unwrap_or(self.dim)
            }
            _ => self.dim,
        };
        // A selector with a spatial constraint reaches the level the command
        // runs in only; an unbounded one reaches every loaded level
        // (EntitySelector.findEntities).
        // A region has no other level: who stands in its own is not where the command looks.
        if s.kind != 's'
            && s.world_limited()
            && self.regions.link.is_some()
            && self
                .command_source
                .is_some_and(|at| at.dimension != self.dim)
        {
            return Vec::new();
        }
        let dims = if s.kind == 's' || s.world_limited() {
            vec![source_dim]
        } else {
            self.loaded_dims()
        };
        let mut out: Vec<(Target, f64)> = Vec::new();
        for dim in dims {
            let back = self.enter_command_level(dim);
            let mut candidates = Vec::new();
            if dim == source_dim {
                candidates.append(&mut source_candidates);
            }
            // EntitySelector.findEntities: a selector without entities (`@a`, `@p`, `@r`, a
            // players-only token) reads the player list alone, which `player_candidates` gave;
            // the level's entities would only be typed one by one and dropped.
            if s.kind != 's' && s.include_entities {
                if s.kind == 'e' && matches!(s.sort, Sort::Arbitrary) && !s.world_limited() {
                    candidates.extend(self.global_selector_candidates());
                } else {
                    candidates.extend(self.level_candidates());
                }
            }
            out.extend(self.native_selector_kept(s, candidates, origin));
            if let Some(back) = back {
                self.enter_command_level(back);
            }
        }
        match s.sort {
            Sort::Nearest => out.sort_by(|a, b| a.1.total_cmp(&b.1)),
            Sort::Furthest => out.sort_by(|a, b| b.1.total_cmp(&a.1)),
            // EntitySelectorParser.ORDER_RANDOM: `Collections.shuffle(c)`, on the JDK's shared
            // random, so the level random draws nothing.
            Sort::Random => horizon_client::random_source::collections_shuffle(&mut out),
            Sort::Arbitrary => {}
        }
        out.into_iter()
            .take(s.limit.max(1))
            .map(|(t, _)| t)
            .collect()
    }
    /// `type=`: every positive must match, no negative may match.
    fn selector_types_match(&self, s: &Selector, ty: &str) -> bool {
        s.types.iter().all(|(want, neg)| {
            let matches = if let Some(tag) = want.strip_prefix('#') {
                self.entity_tag_matches(tag, ty)
            } else {
                want == ty
            };
            matches != *neg
        })
    }
    /// The candidates of the level in place that pass the selector
    /// (EntitySelector.getPredicate).
    pub(super) fn select_in_level(
        &mut self,
        candidates: Vec<Target>,
        s: &Selector,
        origin: [f64; 3],
    ) -> Vec<(Target, f64)> {
        let level = self.experience.level;
        // A selector asks a candidate's type repeatedly; fill the mob id cache once for this
        // selection so `target_type` does not scan every mob for every candidate, unless the
        // cache already names every mob where it stands (the common case when one command
        // block re-runs its selector every tick).
        if candidates.len() >= 4
            && candidates.iter().any(|t| matches!(t, Target::Mob(_)))
            && !self.mob_index.covers(&self.mobs)
        {
            self.mob_index.rebuild(&self.mobs);
        }
        let candidates = self.filter_alive_candidates(s, candidates);
        // Resolve each candidate's type once, for this selection only: the
        // type test below and the one in the loop used to build the string
        // twice per candidate. With no `type=` the loop's test is vacuous
        // and no candidate's type is read at all.
        let mut types: Vec<std::borrow::Cow<'static, str>> = Vec::new();
        let mut candidates = candidates;
        if !s.types.is_empty() {
            types = candidates
                .iter()
                .map(|&t| self.target_type_cow(t))
                .collect();
            // EntitySelector tests the type before any predicate. With no scores=
            // or team= (whose holders may be made as they are read), the rest of
            // the extra filter is a pure test of each candidate, so the ones of
            // another type leave first: `@e[type=marker,tag=…]` no longer reads
            // the tags of every falling block and item in the level.
            if s.scores.is_empty() && s.teams.is_empty() {
                let mut kept = Vec::with_capacity(candidates.len());
                let mut kept_types = Vec::with_capacity(types.len());
                for (t, ty) in candidates.into_iter().zip(types) {
                    if self.selector_types_match(s, &ty) {
                        kept.push(t);
                        kept_types.push(ty);
                    }
                }
                candidates = kept;
                types = kept_types;
            }
        }
        // Scores, teams, tags, NBT, predicates and advancements are the only options that
        // need the extra filter. A type/distance selector skips its set: every candidate
        // already passes.
        let needs_extra = !s.scores.is_empty()
            || !s.teams.is_empty()
            || !s.tags.is_empty()
            || !s.nbt.is_empty()
            || !s.predicates.is_empty()
            || !s.advancements.is_empty();
        let passing = needs_extra.then(|| self.selector_extra_filter(&candidates, s));
        candidates
            .into_iter()
            .enumerate()
            .filter_map(|(i, t)| {
                // `types` holds this candidate's type when the selector named any; with
                // none named the test is vacuous and the "" here is never read. The type
                // test is pure, so it runs before the position lookup it can spare a
                // wrong-typed candidate.
                let ty: &str = types.get(i).map_or("", |ty| ty.as_ref());
                if !self.selector_types_match(s, ty) {
                    return None;
                }
                if !s.include_entities
                    && !t.is_player()
                    && s.types.iter().all(|(w, n)| *n || w != ty)
                    && s.kind != 'e'
                    && s.kind != 'n'
                {
                    return None;
                }
                let p = self.target_position(t)?;
                for (name, neg) in &s.names {
                    let n = self.target_plain_name(t);
                    if (n == *name) == *neg {
                        return None;
                    }
                }
                if let Some(passing) = &passing
                    && !passing.contains(&t)
                {
                    return None;
                }
                let player = match t {
                    // ServerPlayer.gameMode: the real mode, not `creative`.
                    Target::Player => Some((level, self.mode.name())),
                    Target::Guest(conn) => self.guest_level_and_mode(conn),
                    _ => None,
                };
                if let Some((lo, hi)) = s.level
                    && player.is_none_or(|(level, _)| {
                        lo.is_some_and(|l| level < l) || hi.is_some_and(|h| level > h)
                    })
                {
                    return None;
                }
                for (mode, neg) in &s.gamemodes {
                    if player.is_none_or(|(_, current)| (current == mode) == *neg) {
                        return None;
                    }
                }
                let d2 = (p[0] - origin[0]).powi(2)
                    + (p[1] - origin[1]).powi(2)
                    + (p[2] - origin[2]).powi(2);
                if let Some((lo, hi)) = s.distance
                    && (lo.is_some_and(|l| d2 < l * l) || hi.is_some_and(|h| d2 > h * h))
                {
                    return None;
                }
                // x_rotation is the pitch, y_rotation the yaw (getXRot, getYRot). A
                // selector with no rotation filter never reads a rotation.
                let [yaw, pitch] = if s.x_rotation.is_some() || s.y_rotation.is_some() {
                    self.target_rotation(t)
                } else {
                    [0.0; 2]
                };
                if let Some(range) = s.x_rotation
                    && !rotation_in(range, pitch)
                {
                    return None;
                }
                if let Some(range) = s.y_rotation
                    && !rotation_in(range, yaw)
                {
                    return None;
                }
                if s.delta.iter().any(Option::is_some) {
                    let d = s.delta.map(|v| v.unwrap_or(0.0));
                    if let Some(bounds) = self.selector_target_bounds(t) {
                        if !selector_bounds::selector_box(origin, d).intersects(bounds) {
                            return None;
                        }
                    } else {
                        // Unmodeled boxes retain their previous point fallback.
                        for i in 0..3 {
                            let (a, b) = (
                                origin[i].min(origin[i] + d[i]),
                                origin[i].max(origin[i] + d[i]) + 1.0,
                            );
                            if p[i] < a || p[i] >= b {
                                return None;
                            }
                        }
                    }
                }
                Some((t, d2))
            })
            .collect()
    }
    /// `EntityLookup.getEntities`: insertion order for the joined families in
    /// unbounded arbitrary queries. Spatial queries keep their existing path;
    /// their section membership order is a separate traversal.
    pub(in crate::game) fn global_selector_candidates(&self) -> Vec<Target> {
        use super::entity::{Entity as _, entity_lists_of, with_entity};
        let original = self.level_candidates();
        // Counts preserve every occurrence, including nonwalk fallback targets.
        // The map is never iterated to choose order and is not an order store.
        let mut remaining = horizon_client::fast_hash::FxHashMap::<Target, usize>::default();
        remaining.reserve(original.len());
        for target in &original {
            *remaining.entry(*target).or_default() += 1;
        }
        let mut ordered = Vec::with_capacity(original.len());
        let walked = entity_lists_of!(self).walk_in_join_order(|handle, _| {
            if let Some(target) = with_entity!(self, handle, entity => entity.selector_target())
                && let Some(count) = remaining.get_mut(&target)
                && *count > 0
            {
                *count -= 1;
                ordered.push(target);
            }
        });
        // Invalid/unjoined storage retains the whole old path, never a prefix.
        if walked.is_err() {
            return original;
        }
        for target in original {
            let count = remaining.get_mut(&target).expect("an original candidate");
            if *count > 0 {
                *count -= 1;
                ordered.push(target);
            }
        }
        ordered
    }

    /// `EntitySelector.addEntities`: candidates in the level in place. One walk over
    /// the entity lists (a kind added there joins `@e` once it names its
    /// `Target`), then the kinds that are not on the walk. An
    /// unsorted selector lists them in that order.
    pub(in crate::game) fn level_candidates(&self) -> Vec<Target> {
        use super::entity::{Entity as _, entity_lists_of, for_each_entity};
        let mut candidates = Vec::new();
        for_each_entity!(entity_lists_of!(self), entity => {
            candidates.extend(entity.selector_target());
        });
        candidates.extend(self.item_frames.iter().map(|f| Target::Frame(f.id)));
        candidates.extend(self.paintings.iter().map(|p| Target::Painting(p.id)));
        candidates.extend(self.cushions.iter().map(|c| Target::Cushion(c.id)));
        candidates.extend(self.others.iter().map(|o| Target::Other(o.id)));
        candidates.extend(self.fangs.list.iter().map(|f| Target::Fangs(f.id)));
        // The End crystals and the dragon (EndCrystal and EnderDragon
        // are entities of their own).
        candidates.extend(self.crystals.iter().map(|c| Target::Crystal(c.id)));
        candidates.extend(self.dragon.iter().map(|d| Target::Dragon(d.id)));
        candidates.extend(self.ominous_spawners.iter().map(|s| Target::Spawner(s.id)));
        candidates.extend(
            self.breath_clouds
                .iter()
                .filter(|c| c.id != 0)
                .map(|c| Target::Cloud(c.id)),
        );
        // Cast hooks live with their players. The acting player's slot survives
        // a level switch, so only include its hook in its resident level.
        candidates.extend(
            self.fishing_hooks_here()
                .map(|(hook, _)| Target::Hook(hook.id()))
                .filter(|&target| self.level_holds(target)),
        );
        candidates.extend(self.natural_knot_ids().into_iter().map(Target::Knot));
        // `isRemoved` from a mod's call on, though the sweep has not taken it out.
        candidates.retain(|t| !self.target_removed(t));
        candidates
    }
    /// The loaded levels, in the order the server holds them: the
    /// overworld, the nether, the end (MinecraftServer.getAllLevels).
    pub(super) fn loaded_dims(&self) -> Vec<Dim> {
        let mut dims = vec![self.dim];
        dims.extend(self.levels.parked_dims());
        dims.sort_by_key(|d| match d {
            Dim::Overworld => 0,
            Dim::Nether => 1,
            Dim::End => 2,
            Dim::Extra(_) => 3,
        });
        dims
    }
    /// `Level.getEntity`: the entity of the level in place with a network
    /// id, players aside.
    pub(in crate::game) fn level_entity(&self, id: i32) -> Option<Target> {
        self.entity_in_level(self.dim, id as u32)
    }
    /// [`Self::level_entity`] of any loaded level.
    pub(super) fn entity_in_level(&self, dim: Dim, id: u32) -> Option<Target> {
        match self.server_resident_entity(id) {
            horizon_client::join_seq::residency::table::EntityLookup::Found { location, value }
                if location.owner.dimension == dim.key()
                    && !matches!(
                        location.owner.kind,
                        horizon_client::join_seq::residency::Kind::Player
                            | horizon_client::join_seq::residency::Kind::Hook
                            | horizon_client::join_seq::residency::Kind::DragonPart
                    ) =>
            {
                Some(value)
            }
            _ => None,
        }
    }
    /// `ServerLevel.getEntityOrPart` for a part: the `EnderDragonPart` of the
    /// level in place with this network id. `level_entity` does not find it,
    /// as `Level.getEntity` does not: no selector or command reaches a part.
    pub(in crate::game) fn level_dragon_part(&self, id: u32) -> Option<Target> {
        let part = Target::DragonPart(id);
        self.level_holds(part).then_some(part)
    }
    /// `ServerLevel.getEntity`: whether the level in place still holds the
    /// entity a target names. Discard removes mobs from lookup immediately.
    fn level_holds(&self, t: Target) -> bool {
        let Some(id) = self.resident_target_id(t) else {
            return false;
        };
        match self.server_resident_entity(id) {
            horizon_client::join_seq::residency::table::EntityLookup::Found { location, value }
                if location.owner.dimension == self.dim.key() =>
            {
                value == t
                    || matches!(t, Target::Guest(conn) if self.lan_acting == Some(conn) && value == Target::Player)
            }
            _ => false,
        }
    }
    /// Run `f` with the level that holds the entity a target names in place
    /// (the entity ids are unique across the loaded levels) and put the
    /// level back afterwards. `f` does not run when no level holds the
    /// entity.
    pub(in crate::game) fn in_target_level<R>(
        &mut self,
        t: Target,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let dim = match self.left_entity(t) {
            Some(left) => left.level,
            None => self.resident_target_dimension(t)?,
        };
        if dim == self.dim {
            return Some(f(self));
        }
        let back = self.enter_command_level(dim)?;
        let result = f(self);
        self.enter_command_level(back);
        Some(result)
    }
    /// Run `f` in the level that holds a selected entity, or in the level in place for a player or an
    /// entity that no level holds.
    pub(in crate::game) fn where_held<R>(
        &mut self,
        t: Target,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let back = self.enter_level_holding(t);
        let result = f(self);
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        result
    }
    /// Run `f` in the level that holds a selected entity only when that is not the level in place.
    pub(in crate::game) fn in_other_level<R>(
        &mut self,
        t: Target,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let back = self.enter_level_holding(t)?;
        let result = f(self);
        self.enter_command_level(back);
        Some(result)
    }
    /// Put the level of a selected entity other than a player in place; returns the level to put back.
    pub(in crate::game) fn enter_level_holding(&mut self, t: Target) -> Option<crate::game::Dim> {
        if t.is_player() {
            return None;
        }
        let dim = self.resident_target_dimension(t)?;
        self.enter_command_level(dim)
    }
    /// [`Self::in_target_level`] for a command that reads the entity it was
    /// given: a dead player whose body its level no longer holds
    /// (`LivingEntity.tickDeath` removed it at its twentieth tick) is still
    /// the `ServerPlayer` the selector returned (`@s`, a name, `@a`, `@p`,
    /// `@r`), so it is read in its own level until it respawns.
    pub(in crate::game) fn in_read_target_level<R>(
        &mut self,
        t: Target,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        if self.left_entity(t).is_some() || self.resident_target_dimension(t).is_some() {
            return self.in_target_level(t, f);
        }
        let conn = match t {
            Target::Player => self.lan_acting?,
            Target::Guest(conn) => conn,
            _ => return None,
        };
        let guest = self.command_guest(conn).filter(|g| !g.body_present())?;
        let dim = Dim::from_name(guest.dimension);
        if dim == self.dim {
            return Some(f(self));
        }
        let back = self.enter_command_level(dim)?;
        let result = f(self);
        self.enter_command_level(back);
        Some(result)
    }
    /// `EntityType.is(TagKey)`: whether entity type `ty` is in entity type tag `tag` as this
    /// world binds it, nested tags flattened and data packs applied (the selector's
    /// `type=#tag` in `EntitySelectorOptions`, `Entity.isInvulnerableToBase`'s
    /// `#fall_damage_immune`). A tag id without a namespace is `minecraft:`'s.
    pub(in crate::game) fn entity_tag_matches(&self, tag: &str, ty: &str) -> bool {
        let tags = self.entity_type_tags();
        let members = if tag.contains(':') {
            tags.get(tag)
        } else {
            tags.get(&format!("minecraft:{tag}"))
        };
        members.is_some_and(|m| m.contains(ty))
    }
    /// EntityArgument.getEntities / getPlayers / getEntity / getPlayer.
    pub(super) fn entities(&mut self, ctx: &Context, name: &str, players: bool) -> R<Vec<Target>> {
        let Some(Arg::Entity(s)) = ctx.get(name).cloned() else {
            return Ok(vec![self.implied_player()]);
        };
        self.resolve_entity_argument(&s, players)
    }
    /// Resolve an already parsed entity argument against the current command source.
    pub(super) fn resolve_entity_argument(
        &mut self,
        selector: &Selector,
        players: bool,
    ) -> R<Vec<Target>> {
        let found: Vec<Target> = self
            .select(selector)
            .into_iter()
            .filter(|t| !players || t.is_player())
            .collect();
        if found.is_empty() {
            return Err(err(
                if players {
                    "argument.entity.notfound.player"
                } else {
                    "argument.entity.notfound.entity"
                },
                &[],
            ));
        }
        Ok(found)
    }
}
