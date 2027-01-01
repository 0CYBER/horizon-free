//! What command sources still hold once a command sent their entity to another level.
//! `Entity.teleportCrossDimension` makes a new entity there, and a `CommandSourceStack` keeps the
//! old, removed one: `@s` names it, with its UUID as the score holder, and a command that changes
//! the entity itself changes only that one.
use super::{Dim, Game, Target, display_names::falling_block_name};
use horizon_client::{
    advancements::EntityView,
    entities::ArmorStand,
    entity_nbt,
    join_seq::{JoinSeq, Joined as _},
    mobs::Mob,
    save, scoreboard,
    text::Text,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    nbt::Tag,
};
use horizon_items::equipment::Equipment;
use std::borrow::Cow;

/// The `execute on` relations that survive `Entity.setRemoved`.
const KEPT_RELATIONS: [&str; 4] = ["owner", "origin", "target", "attacker"];

/// The entities that left, by what named them.
pub(in crate::game) type LeftEntities = Vec<(Target, Box<LeftEntity>)>;

/// The living entity itself, for what its compound does not answer.
enum Body {
    /// With what it wore: the gear is gone, its attribute modifiers are not
    /// (`LivingEntity.detectEquipmentUpdates` takes them off in a tick).
    Mob(Mob, Equipment),
    Stand(ArmorStand),
}

/// An entity as it left `level`.
pub(in crate::game) struct LeftEntity {
    pub level: Dim,
    /// `getScoreboardName`.
    pub holder: Option<String>,
    pub kind: Cow<'static, str>,
    /// `Entity.getName`.
    pub name: Text,
    /// The same without a CustomName.
    type_name: Text,
    /// The UUID that the display name of a mob or the dragon carries.
    pub hover_uuid: Option<[i32; 4]>,
    pub position: [f64; 3],
    pub rotation: [f32; 2],
    pub eye_height: f64,
    pub bounds: Option<Aabb>,
    pub nbt: Tag,
    /// `TamableAnimal.getRootOwner`.
    pub root_owner: Option<[i32; 4]>,
    view: EntityView,
    body: Option<Body>,
    related: [Vec<Target>; KEPT_RELATIONS.len()],
}

impl LeftEntity {
    /// What `execute on <relation>` finds.
    pub fn related(&self, relation: &str) -> Vec<Target> {
        KEPT_RELATIONS
            .iter()
            .position(|kept| *kept == relation)
            .map_or_else(Vec::new, |i| self.related[i].clone())
    }
    fn set(&mut self, key: &str, value: Tag) {
        if let Tag::Compound(c) = &mut self.nbt {
            c.insert(key.into(), value);
        }
    }
    /// `Entity.load` of a `/data` write, which keeps the UUID.
    fn load(&mut self, tag: Tag) {
        let uuid = self.nbt.get("UUID").cloned();
        self.nbt = tag;
        if let Some(uuid) = uuid {
            self.set("UUID", uuid);
        }
        let on_ground = entity_nbt::flag(&self.nbt, "OnGround");
        let no_gravity = entity_nbt::flag(&self.nbt, "NoGravity");
        entity_nbt::write_saved_flags(&mut self.nbt, on_ground, no_gravity);
        crate::game::persist::write_static_entity_fields(&mut self.nbt);
        let at = entity_nbt::position(&self.nbt).unwrap_or(Vec3::ZERO);
        self.move_to([at.x, at.y, at.z]);
        let [yaw, pitch] = entity_nbt::loaded_rotation_over(&self.nbt, self.rotation);
        self.turn(yaw, Some(pitch));
        self.rename();
        self.view.on_ground = on_ground;
        if let Some(movement) = &mut self.view.movement {
            let motion = entity_nbt::loaded_motion(&self.nbt);
            movement.per_tick = [motion.x, motion.y, motion.z];
        }
    }
    fn rename(&mut self) {
        let name = self.nbt.get("CustomName").map(scoreboard::tag_to_json);
        self.name = name
            .as_ref()
            .map_or_else(|| self.type_name.clone(), scoreboard::comp_text);
        self.view.custom_name = name;
    }
    fn move_to(&mut self, to: [f64; 3]) {
        let [x, y, z] = std::array::from_fn(|i| to[i] - self.position[i]);
        self.bounds = self.bounds.map(|b| b.move_by(Vec3::new(x, y, z)));
        self.position = to;
        self.view.position = to;
        self.set(
            "Pos",
            Tag::List(to.map(|v| Tag::Double(v.to_bits())).to_vec()),
        );
    }
    /// `Entity.forceSetRotation`, an axis that is not a number left alone.
    pub fn turn(&mut self, yaw: f32, pitch: Option<f32>) {
        if yaw.is_finite() {
            self.rotation[0] = yaw;
        }
        if let Some(pitch) = pitch {
            self.rotation[1] = pitch;
        }
        let rotation = self.rotation.map(|v| Tag::Float(v.to_bits()));
        self.set("Rotation", Tag::List(rotation.to_vec()));
    }
}

impl Game<'_> {
    /// The entity `t` named before a running command sent it to another level.
    pub(in crate::game) fn left_entity(&self, t: Target) -> Option<&LeftEntity> {
        self.left_entities
            .iter()
            .find(|(left, _)| *left == t)
            .map(|(_, left)| &**left)
    }
    pub(in crate::game) fn left_entity_mut(&mut self, t: Target) -> Option<&mut LeftEntity> {
        self.left_entities
            .iter_mut()
            .find(|(left, _)| *left == t)
            .map(|(_, left)| &mut **left)
    }
    /// The entities `ids` of the level in place, which are about to leave it, for the command
    /// sources that name them. They go to `left_entities` once they left: from then on that list
    /// answers for them.
    pub(in crate::game) fn leaving_entities(&mut self, ids: &[u32]) -> LeftEntities {
        if self.exec.source_frames == 0 {
            return Vec::new();
        }
        ids.iter()
            .filter_map(|&id| {
                // A general entity keeps its id in the other level.
                let t = self.level_entity(id as i32)?;
                if matches!(t, Target::General(_)) {
                    return None;
                }
                Some((t, Box::new(self.leaving_entity(t)?)))
            })
            .collect()
    }
    /// `t` once `Entity.removeAfterChangingDimensions` took its riders, and a mob's lead and items.
    fn leaving_entity(&mut self, t: Target) -> Option<LeftEntity> {
        let position = self.target_position(t)?;
        let mut nbt = self.command_target_nbt(t)?;
        let body = match t {
            Target::Mob(id) => {
                let worn = self.mob_by_id(id)?.extra.equipment.clone();
                Some(Body::Mob(self.left_mob(id)?, worn))
            }
            Target::Stand(id) => {
                let stand = self.armor_stands.iter().find(|a| a.id == id)?;
                Some(Body::Stand(stand.clone()))
            }
            _ => None,
        };
        let mut view = match &body {
            Some(Body::Mob(mob, _)) => self.removed_mob_entity(mob),
            _ => self.entity_view_asking(t, Default::default()),
        };
        // `command_target_nbt` is the whole compound: a reader asks for it when it needs it.
        view.nbt = None;
        if let Tag::Compound(c) = &mut nbt {
            c.remove(&"Passengers".into());
            if matches!(t, Target::Mob(_)) {
                c.remove(&"equipment".into());
            }
            // `Leashable.dropLeash` keeps a holder that is not found yet.
            let tied = match t {
                Target::Mob(id) => self.mob_by_id(id).is_some_and(|m| m.extra.leash.is_some()),
                Target::Boat(id) => self.boats.iter().any(|b| b.id == id && b.leash.is_some()),
                _ => false,
            };
            if tied {
                c.remove(&"leash".into());
            }
        }
        Some(LeftEntity {
            level: self.dim,
            holder: self.holder_name(t),
            kind: self.target_type_cow(t),
            name: self.target_bare_name(t),
            type_name: self.target_type_name(t),
            hover_uuid: match t {
                Target::Mob(id) | Target::Dragon(id) => self.persist.uuid_of(id),
                _ => None,
            },
            position,
            rotation: self.target_rotation(t),
            eye_height: self.target_eye_height(t),
            bounds: self.selector_target_bounds(t),
            related: KEPT_RELATIONS.map(|relation| self.related(relation, t)),
            root_owner: match t {
                Target::Mob(id) => self.mob_by_id(id).and_then(|m| self.tame_root_owner(m)),
                _ => None,
            },
            view,
            body,
            nbt,
        })
    }
    /// [`Self::entity_view_asking`] for an entity that left, with the scores and the team that the
    /// scoreboard has for it now.
    pub(in crate::game) fn left_entity_view(&self, left: &LeftEntity) -> EntityView {
        let mut view = left.view.clone();
        if let Some(holder) = &left.holder {
            self.refresh_board_view(&mut view, holder);
            view.team = self.left_team(left).map(|t| t.name.clone());
        }
        view
    }
    /// `/data` on `t`, an entity that left.
    pub(super) fn load_left_entity(&mut self, t: Target, mut tag: Tag) {
        let Some(left) = self.left_entity_mut(t) else {
            return;
        };
        if let Tag::Compound(c) = &mut tag {
            c.insert("id".into(), Tag::String(left.kind.as_ref().into()));
        }
        left.load(tag);
        left.view.on_fire = !matches!(
            t,
            Target::Tnt(_) | Target::Crystal(_) | Target::Dragon(_) | Target::Cloud(_)
        ) && matches!(left.nbt.get("Fire"), Some(Tag::Short(ticks)) if *ticks > 0);
        let nbt = left.nbt.clone();
        let mut body = left.body.take();
        match &mut body {
            Some(Body::Mob(mob, _)) => {
                if let Some(mut new) = self.reloaded_mob(&nbt, mob) {
                    new.clean_saved_stacks(&nbt, &self.items().component_defaults);
                    *mob = new;
                }
            }
            Some(Body::Stand(stand)) => {
                if let Some(mut new) = entity_nbt::armor_stand_from_nbt(&nbt, stand.id) {
                    for stack in new.equipment.iter_mut().flatten() {
                        self.clean_stack(stack);
                    }
                    *stand = new;
                }
            }
            None => {
                let name = match t {
                    Target::Item(_) => {
                        let mut stack = nbt.get("Item").and_then(save::item_from_nbt);
                        if let Some(stack) = &mut stack {
                            self.clean_stack(stack);
                        }
                        self.item_entity_name(stack.as_ref())
                    }
                    Target::Falling(_) => {
                        let registry = &self.pack.assets.registry;
                        let state = (nbt.get("BlockState"))
                            .and_then(|state| entity_nbt::falling_state_from_nbt(registry, state));
                        falling_block_name(
                            state.map_or("minecraft:sand", |state| {
                                &self.res.facts().get(state).name
                            }),
                        )
                    }
                    _ => return,
                };
                if let Some(left) = self.left_entity_mut(t) {
                    left.type_name = name;
                    left.rename();
                }
                return;
            }
        }
        if let Some(body) = body {
            self.keep_left_body(t, body, true);
        }
    }
    /// Gives `t` its body back, with what the body answers now: what `Entity.saveWithoutId` writes
    /// of it, its size and, after a load, what a predicate reads.
    fn keep_left_body(&mut self, t: Target, body: Body, loaded: bool) {
        let Some(i) = self.left_entities.iter().position(|(left, _)| *left == t) else {
            return;
        };
        // Not in the list meanwhile, so that what reads `t` finds the body.
        let (_, mut left) = self.left_entities.remove(i);
        let uuid = entity_nbt::uuid(&left.nbt).unwrap_or_default();
        let saved = match &body {
            Body::Mob(mob, _) => entity_nbt::mob_to_nbt(
                mob,
                uuid,
                Some(&left.nbt),
                Some(&self.pack.assets.registry),
                |other| self.persist.uuid_of(other),
            ),
            Body::Stand(stand) => entity_nbt::armor_stand_to_nbt(stand, uuid, Some(&left.nbt)),
        };
        if let Tag::Compound(saved) = saved {
            for (key, value) in saved {
                let name = key.to_string_lossy();
                if left.nbt.get(&name).is_none() || matches!(&*name, "attributes" | "Health") {
                    left.set(&name, value);
                }
            }
        }
        let view = match &body {
            Body::Mob(mob, _) if loaded => Some(self.removed_mob_entity(mob)),
            _ => None,
        };
        let bare = self.lend_body(body);
        let view = view.or_else(|| loaded.then(|| self.entity_view_asking(t, Default::default())));
        left.bounds = self.selector_target_bounds(t);
        left.eye_height = self.target_eye_height(t);
        left.body = self.take_body(t, bare);
        if let Some(view) = view {
            // What `Entity.load` does not read stays, and so does what it gave the view already.
            let old = std::mem::take(&mut left.view);
            left.view = EntityView {
                nbt: None,
                custom_name: old.custom_name,
                on_ground: old.on_ground,
                on_fire: match t {
                    Target::Mob(_) => view.on_fire,
                    _ => old.on_fire,
                },
                sneaking: old.sneaking,
                supporting_block: old.supporting_block,
                in_water: old.in_water,
                tick_count: old.tick_count,
                targeted_entity: old.targeted_entity,
                movement: match t {
                    Target::Mob(_) => view.movement,
                    _ => old.movement,
                },
                ..view
            };
        }
        self.left_entities.insert(i, (t, left));
    }
    /// Puts `body` among the entities of the level in place, with what it wore. Returns what it
    /// wears now, for [`Self::take_body`].
    fn lend_body(&mut self, body: Body) -> Equipment {
        // `JoinList::push` gives it a new join number, so the list stays sorted.
        match body {
            Body::Mob(mut mob, worn) => {
                mob.set_join_seq(JoinSeq::UNJOINED);
                let bare = std::mem::replace(&mut mob.extra.equipment, worn);
                self.mobs.push(mob);
                bare
            }
            Body::Stand(mut stand) => {
                stand.set_join_seq(JoinSeq::UNJOINED);
                self.armor_stands.push(stand);
                Equipment::default()
            }
        }
    }
    fn take_body(&mut self, t: Target, bare: Equipment) -> Option<Body> {
        match t {
            Target::Mob(id) => self.mobs.iter().rposition(|m| m.id == id).map(|i| {
                let mut mob = self.mobs.remove(i);
                let worn = std::mem::replace(&mut mob.extra.equipment, bare);
                Body::Mob(mob, worn)
            }),
            Target::Stand(id) => (self.armor_stands.iter().rposition(|a| a.id == id))
                .map(|i| Body::Stand(self.armor_stands.remove(i))),
            _ => None,
        }
    }
    /// Runs `f` with the body of `t`, if it left, among the entities of the level in place, where
    /// a command looks for the entity it works on.
    pub(super) fn with_left_body<R>(&mut self, t: Target, f: impl FnOnce(&mut Self) -> R) -> R {
        let Some(body) = self.left_entity_mut(t).and_then(|left| left.body.take()) else {
            return f(self);
        };
        let bare = self.lend_body(body);
        let result = f(self);
        let body = self.take_body(t, bare);
        self.cmds.attributes.remove(&t);
        if let Some(body) = body {
            self.keep_left_body(t, body, false);
        }
        result
    }
    /// The end of `TeleportCommand.performTeleport`, which works on the entity that stayed behind.
    pub(super) fn left_entity_lands(&mut self, t: Target) {
        self.clicked_mob_lands(t);
        let Some(left) = self.left_entity_mut(t) else {
            return;
        };
        if left.view.fall_flying {
            return;
        }
        left.view.on_ground = true;
        if let Some(movement) = &mut left.view.movement {
            movement.per_tick[1] = 0.0;
        }
        left.set("OnGround", Tag::Byte(1));
        let [x, _, z] = {
            let motion = entity_nbt::motion(&left.nbt);
            [motion.x, motion.y, motion.z]
        };
        let motion = [x, 0.0, z].map(|v| Tag::Double(v.to_bits()));
        left.set("Motion", Tag::List(motion.to_vec()));
    }
    /// Starts an `execute` chain or a function, whose sources can name an entity that leaves while
    /// it runs. What it returns goes to [`Self::release_sources`].
    pub(in crate::game) fn hold_sources(&mut self) -> usize {
        self.exec.source_frames += 1;
        self.left_entities.len()
    }
    /// Ends it: after the outermost one, no source names an entity that left since.
    pub(in crate::game) fn release_sources(&mut self, held: usize) {
        self.exec.source_frames -= 1;
        if self.exec.source_frames == 0 {
            self.left_entities.truncate(held);
        }
    }
}
