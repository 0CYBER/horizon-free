//! Target dispatch: the level, position and type a command's target names,
//! by family. Moved out of `mod.rs` unchanged (arismoko/horizon#2791's discipline).
use super::*;
use horizon_client::join_seq::{JoinList, JoinSeq, Joined, residency::Kind};
use horizon_client::mobs::Mob;

impl Game<'_> {
    /// Where the resident table files entity `id`, when it files it under `kind` in the level in place.
    /// The table is only read (`EntityTable::peek_location`), as for a mod's `EntityRef` read.
    fn indexed_join(&self, id: u32, kind: Kind) -> Option<JoinSeq> {
        let at = self
            .resident_entities
            .table
            .try_borrow_mut()
            .ok()?
            .peek_location(id)?;
        (at.owner.kind == kind && at.owner.dimension == self.dim.key()).then_some(at.join)
    }
    /// `list.iter().find(|e| id_of(e) == id)`: through the table's row and the list's join search when the table
    /// can say (`O(log n)`), else the scan. The entity found there must carry `id`, so a stale row never answers.
    pub(in crate::game) fn find_listed<'a, T: Joined, const DIRECT: bool>(
        &self,
        list: &'a JoinList<T, DIRECT>,
        kind: Kind,
        id: u32,
        id_of: impl Fn(&T) -> u32,
    ) -> Option<&'a T> {
        if let Some(join) = self.indexed_join(id, kind)
            && let Some(i) = list.locate(join)
            && id_of(&list[i]) == id
        {
            return Some(&list[i]);
        }
        list.iter().find(|e| id_of(e) == id)
    }
    /// The level `t` is in (`Entity.level`): a server's players have their
    /// own, which need not be the one in place; everything else is in the
    /// level in place.
    pub(in crate::game) fn target_level(&self, t: Target) -> Dim {
        let conn = match t {
            Target::Player => self.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        conn.and_then(|c| self.command_guest(c))
            .map_or(self.dim, |g| Dim::from_name(g.dimension))
    }
    /// Whether `t` is currently in spectator mode (`ServerPlayer.isSpectator`).
    pub(in crate::game) fn target_spectator(&self, t: Target) -> bool {
        match t {
            Target::Player => self.spectator(),
            Target::Guest(conn) if self.lan_acting == Some(conn) => self.spectator(),
            Target::Guest(conn) => self.command_guest(conn).is_some_and(|g| g.spectator()),
            _ => false,
        }
    }
    /// Whether `t` is alive (`Entity.isAlive` / `LivingEntity.isAlive`): not
    /// removed, and for living entities still holding positive health.
    pub(in crate::game) fn target_alive(&self, t: Target) -> bool {
        if self.target_removed(&t) {
            return false;
        }
        match t {
            Target::Player => self
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead && p.health.health() > 0.0),
            Target::Guest(conn) if self.lan_acting == Some(conn) => self
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead && p.health.health() > 0.0),
            Target::Guest(conn) => self
                .command_guest(conn)
                .is_some_and(|g| !g.dead && g.health > 0.0),
            Target::Mob(id) => self.mob_by_id(id).is_some_and(|m| !m.removed && m.alive()),
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|a| a.id == id)
                .is_some_and(|a| a.health > 0.0),
            Target::Dragon(id) => self
                .dragon
                .as_ref()
                .filter(|d| d.id == id)
                .is_some_and(|d| d.alive()),
            Target::Item(_)
            | Target::Orb(_)
            | Target::Projectile(_)
            | Target::Frame(_)
            | Target::Painting(_)
            | Target::Boat(_)
            | Target::Cart(_)
            | Target::Other(_)
            | Target::Fangs(_)
            | Target::Crystal(_)
            | Target::DragonPart(_)
            | Target::Tnt(_)
            | Target::Cushion(_)
            | Target::Falling(_)
            | Target::Rocket(_)
            | Target::Trident(_)
            | Target::Spawner(_)
            | Target::Cloud(_)
            | Target::General(_)
            | Target::Hook(_)
            | Target::Knot(_) => true,
        }
    }
    /// Built-in `@e` and `@n` skip dead entities (`EntitySelectorParser`:
    /// `addPredicate(Entity::isAlive)`) before type/predicate filters, sorting,
    /// and limiting. Registered mod selector tokens decide for themselves.
    pub(super) fn filter_alive_candidates(
        &self,
        s: &Selector,
        candidates: Vec<Target>,
    ) -> Vec<Target> {
        if matches!(s.kind, 'e' | 'n') && s.token.is_none() {
            candidates
                .into_iter()
                .filter(|&t| self.target_alive(t))
                .collect()
        } else {
            candidates
        }
    }
    /// `Entity.level` for a target a selector may have found in any loaded level: a player's
    /// own level ([`Self::target_level`]), else the level whose entity table holds it, else the
    /// level in place.
    pub(in crate::game) fn target_entity_level(&self, t: Target) -> Dim {
        if t.is_player() {
            return self.target_level(t);
        }
        self.resident_target_dimension(t)
            .unwrap_or_else(|| self.target_level(t))
    }
    /// The mob with this id, from the mob index when its slot still holds it,
    /// else by a scan of the list. A selection fills the index once so the
    /// per-candidate lookups do not scan every mob each time.
    pub(in crate::game) fn mob_by_id(&self, id: u32) -> Option<&Mob> {
        self.mob_index
            .cached(&self.mobs, id)
            .map(|i| &self.mobs[i])
            .or_else(|| self.mobs.iter().find(|m| m.id == id))
    }
    pub(in crate::game) fn target_position(&self, t: Target) -> Option<[f64; 3]> {
        match t {
            Target::Player => self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]),
            Target::Guest(conn) => self.command_guest(conn).map(|g| g.position),
            Target::Mob(id) => self
                .mob_by_id(id)
                .map(|m| [m.position.x, m.position.y, m.position.z]),
            Target::Item(id) => self
                .find_listed(&self.dropped, Kind::Item, id, |e| e.id)
                .map(|i| [i.position.x, i.position.y, i.position.z]),
            Target::Orb(id) => self
                .find_listed(&self.orbs, Kind::Orb, id, |e| e.id)
                .map(|o| [o.position.x, o.position.y, o.position.z]),
            Target::Projectile(id) => self
                .find_listed(&self.creatures.projectiles, Kind::Projectile, id, |e| e.id)
                .map(|a| [a.position.x, a.position.y, a.position.z]),
            Target::Stand(id) => self
                .find_listed(&self.armor_stands, Kind::Stand, id, |e| e.id)
                .map(|a| [a.position.x, a.position.y, a.position.z]),
            Target::Frame(id) => self.item_frames.iter().find(|f| f.id == id).map(|f| {
                let (lo, hi) = f.bounds();
                [
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                ]
            }),
            Target::Painting(id) => self.paintings.iter().find(|p| p.id == id).map(|p| {
                let (lo, hi) = p.bounds();
                [
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                ]
            }),
            Target::Boat(id) => self
                .find_listed(&self.boats, Kind::Boat, id, |e| e.id)
                .map(|b| [b.position.x, b.position.y, b.position.z]),
            Target::Cart(id) => self
                .find_listed(&self.carts, Kind::Cart, id, |e| e.id)
                .map(|c| [c.position.x, c.position.y, c.position.z]),
            Target::Other(id) => self
                .others
                .iter()
                .find(|o| o.id == id)
                .map(|o| [o.position.x, o.position.y, o.position.z]),
            Target::Crystal(id) => self
                .crystals
                .iter()
                .find(|c| c.id == id)
                .map(|c| [c.position.x, c.position.y, c.position.z]),
            Target::Dragon(id) => self
                .dragon
                .as_ref()
                .filter(|d| d.id == id)
                .map(|d| [d.position.x, d.position.y, d.position.z]),
            Target::Cushion(id) => self
                .cushions
                .iter()
                .find(|c| c.id == id)
                .map(|c| [c.position.x, c.position.y, c.position.z]),
            Target::DragonPart(id) => self.resident_dragon_part(id).map(|(d, i)| {
                let p = d.parts[i].0;
                [p.x, p.y, p.z]
            }),
            Target::Tnt(id) => self
                .find_listed(&self.tnts, Kind::Tnt, id, |e| e.id)
                .map(|t| [t.position.x, t.position.y, t.position.z]),
            Target::Falling(id) => self
                .find_listed(&self.falling, Kind::Falling, id, |e| e.id)
                .map(|f| [f.position.x, f.position.y, f.position.z]),
            Target::Rocket(id) => self
                .find_listed(&self.rockets, Kind::Rocket, id, |e| e.id)
                .map(|r| [r.position.x, r.position.y, r.position.z]),
            Target::Cloud(id) => self.breath_clouds.iter().find(|c| c.id == id).map(|c| c.at),
            Target::Hook(id) => self.fishing_hook_by_id(id).map(|(h, _)| {
                let p = h.position;
                [p.x, p.y, p.z]
            }),
            Target::Trident(id) => self
                .find_listed(&self.tridents, Kind::Trident, id, |e| e.id)
                .map(|t| [t.position.x, t.position.y, t.position.z]),
            Target::Fangs(id) => self.fangs.list.iter().find(|f| f.id == id).map(|f| f.pos),
            Target::Spawner(id) => self
                .ominous_spawners
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.position),
            Target::Knot(id) => self.natural_knot(id).map(|fence| {
                let p = horizon_client::mobs::leash::knot_state(fence).position;
                [p.x, p.y, p.z]
            }),
            // Stage 3's insertion joins live rows; a selector cannot find one yet.
            Target::General(id) => self
                .resident_entities
                .general
                .rows
                .iter()
                .find(|row| row.id == id)
                .map(|row| [row.position.x, row.position.y, row.position.z]),
        }
    }
    /// The target's position at the start of the current tick (`Entity.xo`,
    /// `yo`, `zo`). Stationary kinds that never move on their own report their
    /// current position.
    pub(in crate::game) fn target_previous_position(&self, t: Target) -> Option<[f64; 3]> {
        match t {
            // During a guest's turn `Target::Player` is that guest; the turn
            // installs the guest as `player` but not as `previous_position`
            // (the outer player's), so read the guest's own record there.
            Target::Player => match self.lan_acting {
                Some(conn) => self.command_guest(conn).map(|g| g.previous_position),
                None => self.player.as_ref().map(|_| {
                    [
                        self.previous_position.x,
                        self.previous_position.y,
                        self.previous_position.z,
                    ]
                }),
            },
            Target::Guest(conn) => self.command_guest(conn).map(|g| g.previous_position),
            Target::Mob(id) => self
                .mob_by_id(id)
                .map(|m| [m.previous.x, m.previous.y, m.previous.z]),
            Target::Item(id) => self
                .dropped
                .iter()
                .find(|i| i.id == id)
                .map(|i| [i.previous.x, i.previous.y, i.previous.z]),
            Target::Orb(id) => self
                .orbs
                .iter()
                .find(|o| o.id == id)
                .map(|o| [o.previous.x, o.previous.y, o.previous.z]),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|a| a.id == id)
                .map(|a| [a.previous.x, a.previous.y, a.previous.z]),
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|a| a.id == id)
                .map(|a| [a.previous.x, a.previous.y, a.previous.z]),
            Target::Boat(id) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map(|b| [b.previous.x, b.previous.y, b.previous.z]),
            Target::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| [c.previous.x, c.previous.y, c.previous.z]),
            Target::Dragon(id) => self
                .dragon
                .as_ref()
                .filter(|d| d.id == id)
                .map(|d| [d.previous.x, d.previous.y, d.previous.z]),
            Target::DragonPart(id) => self.resident_dragon_part(id).map(|(d, i)| {
                let p = d.parts[i].1;
                [p.x, p.y, p.z]
            }),
            Target::Tnt(id) => self
                .tnts
                .iter()
                .find(|t| t.id == id)
                .map(|t| [t.previous.x, t.previous.y, t.previous.z]),
            Target::Falling(id) => self
                .falling
                .iter()
                .find(|f| f.id == id)
                .map(|f| [f.previous.x, f.previous.y, f.previous.z]),
            Target::Rocket(id) => self
                .rockets
                .iter()
                .find(|r| r.id == id)
                .map(|r| [r.previous.x, r.previous.y, r.previous.z]),
            Target::Hook(id) => self.fishing_hook_by_id(id).map(|(h, _)| {
                let p = h.previous;
                [p.x, p.y, p.z]
            }),
            Target::Trident(id) => self
                .tridents
                .iter()
                .find(|t| t.id == id)
                .map(|t| [t.previous.x, t.previous.y, t.previous.z]),
            Target::General(id) => self
                .resident_entities
                .general
                .rows
                .iter()
                .find(|row| row.id == id)
                .map(|row| [row.previous.x, row.previous.y, row.previous.z]),
            Target::Frame(_)
            | Target::Painting(_)
            | Target::Other(_)
            | Target::Crystal(_)
            | Target::Cushion(_)
            | Target::Cloud(_)
            | Target::Fangs(_)
            | Target::Spawner(_)
            | Target::Knot(_) => self.target_position(t),
        }
    }
    pub(in crate::game) fn target_type(&self, t: Target) -> String {
        match t {
            Target::Player | Target::Guest(_) => "minecraft:player".into(),
            Target::Mob(id) => self.mob_by_id(id).map_or_else(String::new, |m| {
                horizon_client::command::args::normalize(&m.kind.id)
            }),
            Target::Item(_) => "minecraft:item".into(),
            Target::Orb(_) => "minecraft:experience_orb".into(),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .map_or_else(String::new, |p| p.entity_type().into()),
            Target::Stand(_) => "minecraft:armor_stand".into(),
            Target::General(_) => String::new(),
            Target::Frame(id) => {
                if self.item_frames.iter().any(|f| f.id == id && f.glow) {
                    "minecraft:glow_item_frame".into()
                } else {
                    "minecraft:item_frame".into()
                }
            }
            Target::Painting(_) => "minecraft:painting".into(),
            Target::Boat(id) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map_or_else(|| "minecraft:oak_boat".into(), |b| b.entity_type()),
            Target::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map_or_else(|| "minecraft:minecart".into(), |c| c.kind.id().into()),
            Target::Other(id) => self
                .others
                .iter()
                .find(|o| o.id == id)
                .map_or_else(String::new, |o| o.kind.clone()),
            Target::Crystal(_) => "minecraft:end_crystal".into(),
            // `EnderDragonPart` takes its parent's type.
            Target::Dragon(_) | Target::DragonPart(_) => "minecraft:ender_dragon".into(),
            Target::Tnt(_) => "minecraft:tnt".into(),
            Target::Cushion(_) => "minecraft:cushion".into(),
            Target::Falling(_) => "minecraft:falling_block".into(),
            Target::Rocket(_) => "minecraft:firework_rocket".into(),
            Target::Trident(_) => "minecraft:trident".into(),
            Target::Fangs(_) => "minecraft:evoker_fangs".into(),
            Target::Spawner(_) => "minecraft:ominous_item_spawner".into(),
            Target::Cloud(_) => "minecraft:area_effect_cloud".into(),
            Target::Hook(_) => "minecraft:fishing_bobber".into(),
            Target::Knot(_) => "minecraft:leash_knot".into(),
        }
    }
}

/// The network id of a target that is no player: its entity id.
pub(super) fn non_player_entity_id(t: Target) -> Option<i32> {
    let (Target::Mob(id)
    | Target::Item(id)
    | Target::Orb(id)
    | Target::Projectile(id)
    | Target::Stand(id)
    | Target::Frame(id)
    | Target::Painting(id)
    | Target::Boat(id)
    | Target::Cart(id)
    | Target::Other(id)
    | Target::Fangs(id)
    | Target::Crystal(id)
    | Target::Dragon(id)
    | Target::DragonPart(id)
    | Target::Tnt(id)
    | Target::Cushion(id)
    | Target::Falling(id)
    | Target::Rocket(id)
    | Target::Trident(id)
    | Target::Spawner(id)
    | Target::Cloud(id)
    | Target::Hook(id)
    | Target::General(id)
    | Target::Knot(id)) = t
    else {
        return None;
    };
    i32::try_from(id).ok()
}
