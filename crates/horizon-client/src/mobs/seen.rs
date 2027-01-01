// Included in mobs.rs: the snapshot retains its canonical mobs::Seen path.
/// A snapshot of another entity mobs can see this tick.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Actual registry type, retained without copying its id string.
    pub kind: Arc<MobType>,
    pub in_water: bool,
    pub playing_dead: bool,
    pub last_damage: Option<Damage>,
    pub id: u32,
    pub species: Species,
    pub position: Vec3,
    pub bounds: Aabb,
    pub eye_y: f64,
    pub alive: bool,
    /// `Mob.removed`: the mob has left the level. A removed row is the tick
    /// view's authoritative "gone", unlike `alive` — a dead body still in the
    /// level (`alive` false, `removed` false) has to keep resolving.
    pub removed: bool,
    /// `Entity.isInvulnerable` (the ability flag or the temporary window,
    /// arismoko/horizon#916), which `asValidTarget` refuses a target by (arismoko/horizon#1175): a
    /// valid-target rule the tick's view asks.
    pub invulnerable: bool,
    pub baby: bool,
    /// `Mob.noAi` (`NoAI`): a lead holder with no AI contributes no movement
    /// to the leash elastic (`Leashable.getHolderMovement`).
    pub no_ai: bool,
    /// `equine::controlled`: a player passenger actually steers this mount
    /// (saddled/harnessed, stick in hand where vanilla asks), so a lead
    /// holder's known movement is that player's, not this mob's delta.
    pub player_controlled: bool,
    pub in_love: bool,
    pub tame: bool,
    /// `AbstractHorse.isBred`: the `Bred` flag (`followMommy` reads it).
    pub bred: bool,
    /// A tamed animal's owner (`getOwner`).
    pub owner: Option<[i32; 4]>,
    /// `instanceof Enemy` (what the golems' target predicates test).
    pub hostile: bool,
    pub target: Option<Who>,
    pub health: f32,
    pub variant: u8,
    /// A slime's or magma cube's size.
    pub size: i32,
    /// Dye colour (sheep).
    pub color: u8,
    /// A villager's claimed job site and bed.
    pub job: Option<[i32; 3]>,
    pub bed: Option<[i32; 3]>,
    pub yaw: f32,
    pub velocity: Vec3,
    /// `Entity.getKnownSpeed`: what it moved in its last tick.
    pub known_speed: Vec3,
    /// Who holds this mob's lead.
    pub leash: Option<leash::Holder>,
    /// A llama's caravan head (its id plus one, 0 when not in a caravan).
    pub caravan: u32,
    /// A schooling fish's leader and how many fish follow it.
    pub school: (Option<u32>, i32),
    /// `MobExtra::section` and `section_seq`.
    pub section: ([i32; 3], u64),
    /// A wandering trader's despawn delay.
    pub delay: i32,
    /// `getLastHurtByMob` and its timestamp.
    pub hurt_by: Option<(Who, i32)>,
    /// `getLastHurtMob` target id and attacker tick (`LivingEntity.lastHurtMob`).
    pub last_hurt_mob: Option<(u32, i32)>,
    /// `Entity.isInvisible`: the flag, or the invisibility effect.
    pub invisible: bool,
    /// Whether other mobs' target selection may pick it: false once a mod switched it off
    /// (`BehaviourFlags::untargetable`).
    pub targetable: bool,
    /// What decides how visible it is to a mob that looks for it.
    pub cover: visibility::Cover,
    /// `PathfinderMob.isPanicking`: a running panic goal or the brain's
    /// `IS_PANICKING` memory.
    pub panicking: bool,
    /// A raider in an active raid.
    pub active_raid: bool,
    /// A copper golem's `openedChestPos` (`ContainerUser.hasContainerOpen`).
    pub opened_chest: Option<[i32; 3]>,
    /// `isPassenger`.
    pub passenger: bool,
    /// The vehicle it rides (`getVehicle`): a mob's or a boat's id.
    pub vehicle: Option<u32>,
    /// `LivingEntity.getHitbox`: the box, cut below the seat when riding.
    pub hitbox: Aabb,
    /// `isPushable` and pushed by others (`Entity.push(Entity)` moves it).
    pub pushable: bool,
    /// A sleeping villager, wandering trader or fox vetoes its own `push(Entity)`.
    pub sleeping: bool,
    /// A cold strider (`Strider.isSuffocating`).
    pub cold_strider: bool,
    /// `Ravager.hasLineOfSight`: a stunned or roaring ravager sees nobody.
    pub blind: bool,
    /// `MobCategory` (`monster`, `creature`, ...).
    pub category: &'static str,
    /// A villager's `POTENTIAL_JOB_SITE` and `MEETING_POINT`.
    pub potential_job: Option<[i32; 3]>,
    pub meeting: Option<[i32; 3]>,
    /// A villager's vanilla profession projection, absent for unknown IDs.
    pub profession: Option<u8>,
    pub custom_profession: Option<Arc<str>>,
    /// A llama's strength or a horse's markings.
    pub secondary_variant: u8,
    /// A villager's experience.
    pub xp: i32,
    /// What other villagers read of a villager's state and brain.
    pub villager: Option<Arc<villager::Seen>>,
    /// A horse's breeding stock: the `MAX_HEALTH` value (`canParent` reads it
    /// too), and the `JUMP_STRENGTH` and `MOVEMENT_SPEED` base values (0 for any other mob).
    pub stats: [f64; 3],
    /// `Wolf.isInSittingPose`.
    pub sitting: bool,
    /// `TamableAnimal.isInSittingPose` (`DATA_FLAGS_ID & 1`): the pose a
    /// cat's chest/bed goal writes without an order to sit, which
    /// `ChestBlock.isCatSittingOnChest` reads.
    pub sitting_pose: bool,
    /// `Entity.isSilent`.
    pub silent: bool,
    /// `Cat.isLying` or `isRelaxStateOne`.
    pub lying: bool,
    /// `Entity.isVehicle` or `isPassenger`.
    pub ridden: bool,
    pub is_vehicle: bool,
    /// `Attributes.KNOCKBACK_RESISTANCE`.
    pub knockback_resistance: f64,
    /// The active effects, without namespace (`slowness`, `poison`...).
    pub effects: Vec<&'static str>,
    /// A piglin's `HUNTED_RECENTLY` memory.
    pub hunted_recently: bool,
    /// A piglin's `HURT_BY` memory.
    pub hurt_recently: bool,
    /// `Hoglin.canBeHunted`: an adult hoglin without `CannotBeHunted`.
    pub huntable: bool,
    /// A piglin's saved `CannotHunt` flag (`AbstractPiglin.canHunt` is its
    /// inverse); false for the species that cannot hunt at all.
    pub cannot_hunt: bool,
    /// A piglin's or brute's `ANGRY_AT` memory while its anger counter
    /// stands: who `PiglinAi.broadcastAngerTarget`'s
    /// `setAngerTargetIfCloserThanCurrent` compares the new target against.
    /// `None` for every other species, and once the anger has run out.
    pub angry_at: Option<Who>,
    /// The mob's effective `Attributes.FOLLOW_RANGE`.
    pub follow_range: f64,
    /// A happy ghast's `isOnStillTimeout` (a player on its back holds it).
    pub still: bool,
    /// `Armadillo.isScared`: rolling, rolled up or unrolling (spiders avoid
    /// only an armadillo that isn't).
    pub armadillo_scared: bool,
    /// `Entity.isVehicle`: something rides it.
    pub carrying: bool,
    /// Pushes given or taken so far this tick, while the collision cap is on.
    pub collisions: u32,
}
impl Seen {
    /// Whether `canBeCollidedWith` can ever hold for this kind: the slots
    /// [`MobWorld::others_solid`] lists.
    pub fn may_block_mobs(&self) -> bool {
        matches!(self.species, Species::Shulker | Species::HappyGhast)
    }
    /// `canBeCollidedWith(mover)` for a mob of species `mover` moving into
    /// it (`EntityGetter.getEntityCollisions`): a living shulker
    /// (`Shulker`), or an adult happy ghast held still, or carrying someone
    /// when the mover is a happy ghast too (`HappyGhast`). Every other mob
    /// keeps `Entity`'s false.
    pub fn blocks_mob(&self, mover: Species) -> bool {
        match self.species {
            Species::Shulker => self.alive,
            Species::HappyGhast => {
                self.alive
                    && !self.baby
                    && (self.still || (self.carrying && mover == Species::HappyGhast))
            }
            _ => false,
        }
    }
    /// `LivingEntity.hasEffect`, by id without namespace.
    pub fn has_effect(&self, effect: &str) -> bool {
        self.effects.contains(&effect)
    }
}

/// A copy of a mob can be edited away from its list and put back in the same slot.
#[derive(Debug, Default)]
struct VehicleView(u64);

impl Clone for VehicleView {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Reserves `rows` row numbers no mob carries yet.
fn reserve_rows(rows: usize) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(rows as u64, Ordering::Relaxed)
}
/// Whether the view of `m` reads the active item tables (equipment visibility,
/// villager food), which can change without a write to the mob. A native
/// replacement can also change food points.
fn reads_items(m: &Mob) -> bool {
    !m.extra.equipment.is_empty()
        || (m.species() == Species::Villager
            && villager::ext(m).is_some_and(|e| !e.inventory.is_empty()))
}

/// Each filtered pass reserves a fresh range of row numbers. A number matches only
/// the same untouched mob in the same slot of the immediately preceding snapshot,
/// even across compaction, level swaps and removal followed by reuse of an id.
#[derive(Default)]
pub struct VehicleViews {
    first: u64,
}

impl VehicleViews {
    pub fn refresh(
        &mut self,
        mobs: &mut crate::join_seq::JoinList<Mob>,
        rows: &mut Vec<Seen>,
        view: impl Fn(&Mob) -> Seen,
    ) {
        let first = reserve_rows(mobs.len());
        rows.truncate(mobs.len());
        rows.reserve(mobs.len() - rows.len());
        let mut i = 0;
        // Only record the row number here. Normal list writes call Joined::touch.
        mobs.for_each_quiet(|m| {
            if i == rows.len() {
                rows.push(view(m));
            } else if reads_items(m) || m.vehicle_view.0 != self.first + i as u64 {
                rows[i] = view(m);
            }
            m.vehicle_view = VehicleView(first + i as u64);
            i += 1;
        });
        self.first = first;
    }
}

/// Which rows of a mob pass are still current after a host callback. Every mutable
/// loan of a mob clears its number ([`crate::join_seq::Joined::touch`]), so a number
/// that still matches covers the whole time since the row was made: the callback, and
/// what other mobs' turns did to this one before it.
#[derive(Default)]
pub struct CallbackViews {
    first: u64,
    /// The list's ids, in order, when every row was last made.
    ids: Vec<u32>,
}

/// What [`CallbackViews::check`] says of one place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    Current,
    /// The same mob, perhaps changed: make its row again.
    Stale,
    /// Another mob stands here: make every row again.
    Moved,
}

impl CallbackViews {
    /// Every row was just made from `mobs`.
    pub fn rebuilt(&mut self, mobs: &mut crate::join_seq::JoinList<Mob>) {
        self.first = reserve_rows(mobs.len());
        self.ids.clear();
        mobs.for_each_quiet(|m| {
            let row = self.first + self.ids.len() as u64;
            self.ids.push(m.id);
            Self::number(m, row);
        });
    }
    /// The row of the mob at `index` was just made again.
    pub fn refreshed(&self, mobs: &mut crate::join_seq::JoinList<Mob>, index: usize) {
        mobs.update_quiet(index, |m| Self::number(m, self.first + index as u64));
    }
    /// Whether `mobs` can hold the same mobs in the same places ([`Self::check`] tells of each).
    pub fn same_len(&self, mobs: &[Mob]) -> bool {
        self.ids.len() == mobs.len()
    }
    #[inline]
    pub fn check(&self, index: usize, m: &Mob) -> RowState {
        if m.vehicle_view.0 == self.first + index as u64 {
            RowState::Current
        } else if self.ids[index] == m.id {
            RowState::Stale
        } else {
            RowState::Moved
        }
    }
    /// A row that reads the item tables gets no number: it is made again every time.
    fn number(m: &mut Mob, row: u64) {
        m.vehicle_view = VehicleView(if reads_items(m) { 0 } else { row });
    }
}
