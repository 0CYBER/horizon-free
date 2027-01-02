//! Potions and status effects in the game: drinking (`PotionItem` via
//! `Consumable`), throwing splash/lingering potions (`ThrownSplashPotion`),
//! filling glass bottles (`BottleItem`), the per-tick effect application,
//! effect attribute modifiers and the HUD effect icons (`Hud.extractEffects`).
#[path = "potions/cloud_particle.rs"]
mod cloud_particle;
#[path = "potions/cloud_water.rs"]
mod cloud_water;
use super::{
    Game, Screen,
    combat::PlayerCredit,
    dragon::{Breath, FightPlayer, FightWho},
    item_draw::owner_at,
    remote_projectiles::cloud_client_tick,
    splash_water::thrown_block_hit,
};
pub(in crate::game) use cloud_water::write_cloud_data_fields;
use horizon_assets::item_model::DisplayContext;
use horizon_client::health::{DamageLevel, HurtSource};
use horizon_client::join_seq::{JoinSeq, RestoreOrder};
use horizon_client::lan::playerdata::ints_uuid;
use horizon_client::{
    block_entity_render::vertex_light,
    brewing,
    effects::{EffectAction, EffectInstance, OmenTick, PlayerEffects},
    hud::HudBatch,
    hud_layout, hud_overlays, inventory_effects,
    items::ItemStack,
    mesher::Vertex,
    mobs::{Damage, DamageKind, Mob, NamedDamage, Who},
    particles::{ParticleOptions, ParticleType},
    projectiles::{Projectile, ProjectileKind},
    text::Text,
};
use horizon_core::nbt::Tag;
use horizon_core::{
    geometry::{Aabb, Axis, Direction, Vec3},
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use mod_api::{EffectApplicable, EffectTickChange, EntityRef, LivingRef, PlayerFood};

use self::cloud_tick::{admit, live_nbt, used};

/// Per-cloud settings; natural lingering clouds keep their creation defaults.
pub(super) struct CloudSettings {
    pub(super) wait_time: i32,
    pub(super) reapplication_delay: i32,
    pub(super) radius_on_use: f32,
    pub(super) duration_on_use: i32,
    pub(super) duration_scale: f32,
}
impl CloudSettings {
    fn lingering() -> Self {
        Self {
            wait_time: LINGERING_WAIT,
            reapplication_delay: REAPPLICATION_DELAY,
            radius_on_use: -0.5,
            duration_on_use: 0,
            duration_scale: 0.25,
        }
    }
}

/// A thrown splash or lingering potion in flight. It carries no rotation:
/// vanilla's `Projectile.updateRotation` turns its tracked `xRot`/`yRot`
/// toward the motion every tick, but nothing here can show it — the renderer
/// billboards the item to the camera, the LAN sync carries only position and
/// motion, and the potion is not saved with its chunk. (The projectiles-list
/// potions do keep a rotation, in `projectiles.rs`.)
#[derive(Clone, Debug)]
pub(super) struct ThrownPotion {
    join: horizon_client::join_seq::JoinSeq,
    /// Its entity id once a server's clients track it (0 until then).
    pub(super) id: u32,
    /// The spawn type is independent of the displayed DATA_ITEM_STACK.
    pub(super) kind: &'static str,
    stack: ItemStack,
    /// The position before the last tick, for drawing between ticks.
    pub(super) previous: Vec3,
    pub(super) position: Vec3,
    velocity: Vec3,
    age: u32,
    /// `Projectile.getOwner`'s display name: the player who threw it (none
    /// for a dispenser's).
    owner: Option<Text>,
    /// `Projectile.getOwner` as a target: the thrower (`Who::Player`, a
    /// guest's with `guest` set), none for a dispenser's or a server's.
    thrower: Option<Who>,
    /// On a server, the guest (by connection) who threw it.
    guest: Option<u32>,
    /// `Projectile.leftOwner`: until then it can't hit its thrower.
    left_owner: bool,
    /// `Projectile.lastDeflectedBy`: a mob deflects it once in a row.
    last_deflected_by: Option<u32>,
    /// `Entity.random`: `ProjectileDeflection.REVERSE` draws from the
    /// projectile's own source, not the level's.
    random: EntityRandom,
}
horizon_client::impl_joined!(ThrownPotion);
/// `AreaEffectCloud` wait time set by `ThrownLingeringPotion.onHitAsPotion`.
pub(super) const LINGERING_WAIT: i32 = 10;
/// `AreaEffectCloud.DEFAULT_REAPPLICATION_DELAY`.
const REAPPLICATION_DELAY: i32 = 20;

#[path = "potions/cloud_tick.rs"]
mod cloud_tick;
pub(in crate::game) use cloud_particle::{block_state_text, item_particle_stack, particle_options};
pub(in crate::game) use cloud_tick::CloudDoses;
#[cfg(feature = "upstream-parallel-mobs")]
pub(in crate::game) use cloud_tick::EntityTags;
/// An entity a cloud has affected (`AreaEffectCloud.victims`).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Victim {
    Mob(u32),
    Player(FightWho),
}
/// A potion-bearing `AreaEffectCloud`: its effects, settings and recent victims.
pub(super) struct PotionCloud {
    pub(super) settings: CloudSettings,
    effects: Vec<(&'static str, i32, i32)>,
    /// The effects above that were added hidden (`MobEffectInstance.isVisible` false: no
    /// particles); the instances the cloud applies are copies and keep that.
    hidden: Vec<&'static str>,
    /// The effects above that were ambient (`MobEffectInstance.isAmbient`).
    ambient: Vec<&'static str>,
    /// `AreaEffectCloud.radiusPerTick`: natural clouds use `-radius / duration`.
    pub(super) radius_per_tick: f32,
    /// The potion's colour (`PotionContents.getColor`).
    color: u32,
    /// `AreaEffectCloud.customParticle`: the `custom_particle` compound as saved.
    custom_particle: Option<Tag>,
    /// Each victim and the tick it can be affected again.
    victims: Vec<(Victim, i32)>,
    /// Who its instant damage names (`indirectMagic(cloud, owner)`): the
    /// thrower, else the cloud.
    source: Text,
    /// `AreaEffectCloud.getOwner`: the thrower (`ThrownLingeringPotion.onHitAsPotion`), whose
    /// kill a mob's death to its instant damage is.
    owner: Option<Who>,
    /// On a server, the guest (by connection) who threw it.
    guest: Option<u32>,
    /// `AreaEffectCloud.owner`'s stored UUID (`EntityReference`): the live
    /// `owner`/`guest` it resolves to at load, and again at each dose while
    /// unresolved (the owner may load after the cloud).
    pub(super) owner_uuid: Option<[i32; 4]>,
    /// `PotionContents.customColor` is present, even at the base colour:
    /// present is not equal to absent, so the save gate writes it.
    has_custom_color: bool,
    /// `PotionContents.customName` as saved, written back verbatim.
    custom_name: Option<Tag>,
}
impl PotionCloud {
    /// `AreaEffectCloud.updateParticle`: the custom particle when one is set,
    /// else an entity effect in the potion's colour. Block and item payloads
    /// resolve only against a game (`Game::resolved_cloud_particle`); this is
    /// what they (and anything undecodable) fall back to here.
    pub(super) fn particle(&self) -> ParticleOptions {
        self.custom_particle
            .as_ref()
            .and_then(cloud_particle::custom_particle_options)
            .unwrap_or_else(|| {
                let c = |shift: u32| (self.color >> shift & 255) as f32 / 255.0;
                ParticleOptions::colored(ParticleType::EntityEffect, [c(16), c(8), c(0), 1.0])
            })
    }
}

/// `Projectile.getOwner` of a thrown potion: what its `indirectMagic` damage
/// is named after and who it counts against. Nothing for a dispenser's or a
/// summoned potion nobody owns, the potion itself then naming the death
/// message.
#[derive(Clone, Debug, Default)]
pub(super) struct PotionOwner {
    /// The thrower's name, when it has one.
    name: Option<Text>,
    /// The mob that threw it (a witch): the hurt is its kill credit, as
    /// `indirectMagic(potion, owner)` gives it. A player's throw is the
    /// potion's own and only `name`s the message.
    attacker: Option<u32>,
    /// A player threw it: the water damage `indirectMagic` deals is theirs.
    player: bool,
    /// On a server, the guest (by connection) who threw it: whose kill the mobs it hurts are
    /// (`LivingEntity.lastHurtByPlayer`).
    guest: Option<u32>,
    /// Its entity id, 0 when it is not known: the `DamageSource.getEntity` a hit's hooks hear.
    entity: i32,
}
impl PotionOwner {
    /// The owner as a damage source's causing entity.
    fn who(&self) -> Option<Who> {
        match self.attacker {
            Some(id) => Some(Who::Mob(id)),
            None => self.player.then_some(Who::Player),
        }
    }
}
pub(super) fn mob_effect_id(id: &str) -> Option<&'static str> {
    brewing::effect(id).map(|e| brewing::namespaced(e.id))
}
/// `LivingEntity.canBeAffected`: each effect with an `immune_to_*` entity tag
/// is refused to the kinds in that tag (infested, freezing, oozing,
/// regeneration, poison, wither, weakness). The mobs' own overrides moved
/// into these tags in 26.4. `WitherBoss.addEffect` refusing everything is
/// `Mob::add_effect`'s: a cloud still takes the wither as a victim
/// (`AreaEffectCloud` asks `canBeAffected`), so its instant effects land and
/// it shrinks.
pub(super) fn mob_can_be_affected(
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    kind: &str,
    effect: &str,
) -> bool {
    let effect = effect.trim_start_matches("minecraft:");
    let kind = kind.trim_start_matches("minecraft:");
    let tag = match effect {
        "infested" | "freezing" | "oozing" | "regeneration" | "poison" | "wither" | "weakness" => {
            format!("minecraft:immune_to_{effect}")
        }
        _ => return true,
    };
    !tags
        .get(&tag)
        .is_some_and(|t| t.contains(&format!("minecraft:{kind}")))
}
/// What a player's body was last given for its effects and enchantments:
/// a guest keeps their own while the host's are in `PotionState`.
#[derive(Default)]
pub(super) struct BodyPotions {
    pub(super) applied: Vec<(&'static str, &'static str, f64, &'static str)>,
    protection_for: Option<(u64, Vec<Option<ItemStack>>)>,
    enchant_modifiers: Vec<(String, String, f64, String)>,
}
/// Effects, thrown potions and the attribute modifiers last applied.
#[derive(Default)]
pub(super) struct PotionState {
    pub(super) effects: PlayerEffects,
    pub(super) thrown: Vec<ThrownPotion>,
    /// The area effect clouds a server tracks (game/network/remote_projectiles.rs).
    pub(super) clouds: Vec<super::remote_projectiles::RemoteCloud>,
    pub(super) applied: Vec<(&'static str, &'static str, f64, &'static str)>,
    /// Armor the protection table was computed for.
    protection_for: Option<(u64, Vec<Option<ItemStack>>)>,

    /// Enchantment attribute modifiers on the player: (attribute, id, amount, operation).
    pub(super) enchant_modifiers: Vec<(String, String, f64, String)>,
    /// The clouds' mob doses due in this tick's mob loop.
    pub(super) cloud_doses: cloud_tick::CloudDoses,
}

impl PotionState {
    /// Trade the player's own state (effects and what their body was given)
    /// with a guest's, around `as_guest`. Potions in flight stay.
    pub(super) fn swap_player(&mut self, effects: &mut PlayerEffects, body: &mut BodyPotions) {
        std::mem::swap(&mut self.effects, effects);
        std::mem::swap(&mut self.applied, &mut body.applied);
        std::mem::swap(&mut self.protection_for, &mut body.protection_for);
        std::mem::swap(&mut self.enchant_modifiers, &mut body.enchant_modifiers);
    }
    /// Thrown potions in flight as (entity type, position, motion), for the
    /// dispenser parity fixture.
    pub(super) fn thrown_entities(&self) -> Vec<(&'static str, Vec3, Vec3)> {
        self.thrown
            .iter()
            .map(|t| (t.kind, t.position, t.velocity))
            .collect()
    }
    pub(super) fn clear_thrown(&mut self) {
        self.thrown.clear();
    }
    /// Their entity ids, for a server to number them.
    pub(super) fn thrown_ids(&mut self) -> impl Iterator<Item = &mut u32> {
        self.thrown.iter_mut().map(|t| &mut t.id)
    }
    /// The numbered ones as a server's clients track them: (id, entity
    /// type, item, position, motion).
    pub(super) fn thrown_tracked(
        &self,
    ) -> impl Iterator<Item = (u32, &'static str, &ItemStack, Vec3, Vec3)> {
        self.thrown
            .iter()
            .filter(|t| t.id != 0)
            .map(|t| (t.id, t.kind, &t.stack, t.position, t.velocity))
    }
    /// `handleAddEntity` for a thrown potion or bottle on a server's client:
    /// drawn where the server says (its item comes in its entity data).
    pub(super) fn add_remote_thrown(&mut self, id: u32, kind: &str, at: Vec3, velocity: Vec3) {
        self.thrown.retain(|t| t.id != id);
        let kind = thrown_kind(kind);
        self.thrown.push(ThrownPotion {
            join: horizon_client::join_seq::JoinSeq::next(),
            id,
            kind,
            stack: ItemStack::new(kind, 1),
            previous: at,
            position: at,
            velocity,
            age: 0,
            owner: None,
            thrower: None,
            guest: None,
            left_owner: false,
            last_deflected_by: None,
            random: EntityRandom::own(LegacyRandom::new(i64::from(id))),
        });
    }
    /// ThrowableItemProjectile.DATA_ITEM_STACK: the potion it shows.
    pub(super) fn remote_thrown_item(&mut self, id: u32, stack: ItemStack) {
        if let Some(t) = self.thrown.iter_mut().find(|t| t.id == id) {
            t.stack = stack;
        }
    }
    /// A server's move: thrown potions have no interpolation handler, so
    /// `moveOrInterpolateTo` puts them there at once. False when `id` isn't one.
    pub(super) fn move_remote_thrown(&mut self, id: u32, at: Vec3) -> bool {
        let Some(t) = self.thrown.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.position = at;
        true
    }
    /// `handleSetEntityMotion` for a thrown potion. False when `id` isn't one.
    pub(super) fn remote_thrown_motion(&mut self, id: u32, velocity: Vec3) -> bool {
        let Some(t) = self.thrown.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.velocity = velocity;
        true
    }
    pub(super) fn remove_remote_thrown(&mut self, id: u32) {
        self.thrown.retain(|t| t.id != id);
    }
    pub(super) fn has_thrown(&self, id: u32) -> bool {
        self.thrown.iter().any(|t| t.id == id)
    }
}

/// The drinks whose own effects `Game::drink` gives.
pub(super) fn is_drink(stack: &ItemStack) -> bool {
    matches!(
        &*stack.item,
        "minecraft:potion" | "minecraft:ominous_bottle"
    )
}
/// The entity type of a thrown potion or bottle.
fn thrown_kind(kind: &str) -> &'static str {
    match kind {
        "minecraft:lingering_potion" => "minecraft:lingering_potion",
        "minecraft:experience_bottle" => "minecraft:experience_bottle",
        _ => "minecraft:splash_potion",
    }
}

/// `BottleItem.use`: find a living `AreaEffectCloud` owned by an `EnderDragon`
/// within the player's box grown by 2, and shrink its radius by 0.5. Gives
/// the cloud's position when one was found.
pub(super) fn collect_dragon_breath(
    player_box: Aabb,
    clouds: &mut horizon_client::join_seq::ResidentList<super::dragon::Breath>,
) -> Option<[f64; 3]> {
    let search_box = player_box.inflate(Vec3::new(2.0, 2.0, 2.0));
    if let Some(i) = clouds.iter().position(|c| {
        if !c.from_dragon || c.potion.is_some() || super::dragon::breath_expired(c.age, c.duration)
        {
            return false;
        }
        let r = f64::from(c.radius);
        let cloud_box = Aabb::new(
            Vec3::new(c.at[0] - r, c.at[1], c.at[2] - r),
            Vec3::new(c.at[0] + r, c.at[1] + 0.5, c.at[2] + r),
        );
        search_box.intersects(cloud_box)
    }) {
        let at = clouds[i].at;
        clouds.update(i, |c| c.radius = (c.radius - 0.5).max(0.0));
        Some(at)
    } else {
        None
    }
}

/// `MobEffect.withSoundOnAdded`: the sound `onEffectAdded` plays when the
/// effect is new on an entity (`MobEffects`: the three omens).
pub(super) fn sound_on_added(effect: &str) -> Option<&'static str> {
    match effect.strip_prefix("minecraft:").unwrap_or(effect) {
        "bad_omen" => Some("minecraft:event.mob_effect.bad_omen"),
        "trial_omen" => Some("minecraft:event.mob_effect.trial_omen"),
        "raid_omen" => Some("minecraft:event.mob_effect.raid_omen"),
        "freezing" => Some("minecraft:event.mob_effect.freezing"),
        _ => None,
    }
}

include!("potions/clouds.rs");
include!("potions/effects.rs");
include!("potions/hud.rs");
include!("potions/thrown.rs");
include!("potions/use_item.rs");

#[cfg(test)]
#[path = "potions/arrow_kill_effect_tests.rs"]
mod arrow_kill_effect_tests;
#[cfg(test)]
#[path = "potions/depleted_absorption_tests.rs"]
mod depleted_absorption_tests;
#[cfg(test)]
#[path = "potions/mob_absorption_max_tests.rs"]
mod mob_absorption_max_tests;
#[cfg(test)]
#[path = "potions/mob_health_boost_tests.rs"]
mod mob_health_boost_tests;
#[cfg(test)]
#[path = "potions/sound_on_added_tests.rs"]
mod sound_on_added_tests;
#[cfg(test)]
#[path = "potions/tests.rs"]
mod tests;
#[cfg(test)]
#[path = "potions/xp_bottle_tests.rs"]
mod xp_bottle_tests;

#[cfg(test)]
#[path = "potions/mob_instant_splash_tests.rs"]
mod mob_instant_splash_tests;
#[cfg(test)]
#[path = "potions/potion_contents_tests.rs"]
mod potion_contents_tests;
#[cfg(test)]
#[path = "potions/potion_difficulty_tests.rs"]
mod potion_difficulty_tests;
#[cfg(test)]
#[path = "potions/potion_knockback_tests.rs"]
mod potion_knockback_tests;
#[cfg(test)]
#[path = "potions/spectator_potion_tests.rs"]
mod spectator_potion_tests;

#[cfg(test)]
#[path = "potions/waterlogged_bottle_tests.rs"]
mod waterlogged_bottle_tests;

#[cfg(test)]
#[path = "potions/cloud_dose_order_tests.rs"]
mod cloud_dose_order_tests;

#[cfg(test)]
fn with_effect_game(group: i32, command: Option<&str>, test: impl FnOnce(&mut Game<'_>)) {
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h{group}-{:?}", std::thread::current().id()))
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
    game.creative = true;
    if let Some(command) = command {
        assert!(game.run_command(command));
    }
    game.load_ticking_neighbourhood(0, 0);
    test(&mut game);
}

#[cfg(test)]
fn effect_pig(game: &Game<'_>, group: i32, n: i32) -> usize {
    let i: Vec<usize> = (0..game.mobs.len())
        .filter(|&i| game.persist.uuid_of(game.mobs[i].id) == Some([group, 0, 0, n]))
        .collect();
    assert_eq!(i.len(), 1, "one live pig with UUID {n}");
    i[0]
}

#[cfg(test)]
mod arrow_contents {
    //! Actual in-memory Game potion paths. No run loop, world load or server startup.
    use super::*;
    use horizon_client::chunk::Chunk;
    use serde_json::{Value, json};
    use std::{path::PathBuf, sync::Arc};

    fn stack(row: &Value) -> ItemStack {
        let mut stack = ItemStack::new("minecraft:tipped_arrow", 1);
        if let Some(potion) = row["potion"].as_str() {
            stack = stack.with_potion(&format!("minecraft:{potion}"));
        }
        let effects = row["custom"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                Tag::compound([
                    (
                        "id",
                        Tag::String(
                            format!("minecraft:{}", e["id"].as_str().unwrap())
                                .as_str()
                                .into(),
                        ),
                    ),
                    ("duration", Tag::Int(e["duration"].as_i64().unwrap() as i32)),
                    ("amplifier", Tag::Int(e["amp"].as_i64().unwrap() as i32)),
                    (
                        "ambient",
                        Tag::Byte(i8::from(e["ambient"].as_bool().unwrap())),
                    ),
                    (
                        "show_particles",
                        Tag::Byte(i8::from(e["visible"].as_bool().unwrap())),
                    ),
                ])
            })
            .collect();
        stack
            .data_mut()
            .potion_extra
            .push(("custom_effects".into(), Tag::List(effects)));
        if let Some(color) = row["color"].as_i64() {
            stack
                .data_mut()
                .potion_extra
                .push(("custom_color".into(), Tag::Int(color as i32)));
        }
        if let Some(name) = row["name"].as_str() {
            stack
                .data_mut()
                .potion_extra
                .push(("custom_name".into(), Tag::String(name.into())));
        }
        stack
    }
    #[test]
    #[ignore = "explicit HORIZON_TEST_RESOURCES and isolated potion oracle input/output"]
    fn actual_arrow_contents_match_pinned_methods() {
        let root =
            PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("explicit resources"));
        let input =
            PathBuf::from(std::env::var_os("HORIZON_POTION_INPUT").expect("explicit input"));
        let output =
            PathBuf::from(std::env::var_os("HORIZON_POTION_OUTPUT").expect("explicit output"));
        let expected: Vec<Value> = serde_json::from_slice(
            &std::fs::read(
                std::env::var_os("HORIZON_POTION_EXPECTED").expect("pinned method output"),
            )
            .unwrap(),
        )
        .unwrap();
        let rows: Vec<Value> = serde_json::from_slice(&std::fs::read(input).unwrap()).unwrap();
        crate::game::resource_load::integrated_test_game!(
            game,
            root,
            std::env::current_dir().unwrap()
        );
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(0, 64, 0, stone).unwrap();
        assert_eq!(rows.len(), 7, "all seven arrow cases must execute");
        let mut results = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let id = row["id"].clone();
            let mut arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.,
                    critical: false,
                    effect: None,
                },
                Vec3::new(0.5, 64.5, 0.5),
                None,
            );
            let st = arrow.arrow.as_mut().unwrap();
            st.pickup_item = stack(row);
            st.in_ground = true;
            st.in_ground_time = 598;
            st.last_state = Some(stone);
            arrow.stuck = true;
            let rain = |_| false;
            let scene = game.arrow_scene(&rain);
            horizon_client::arrows::tick(&mut arrow, &scene, &[]);
            let st = arrow.arrow.as_ref().unwrap();
            let item599 = st
                .pickup_item
                .item
                .trim_start_matches("minecraft:")
                .to_owned();
            let color599 = st.potion_color().map_or(-1, |v| v as i32);
            horizon_client::arrows::tick(&mut arrow, &scene, &[]);
            let st = arrow.arrow.as_ref().unwrap();
            results.push(json!({"id":id,"item599":item599,"color599":color599,"item600":st.pickup_item.item.trim_start_matches("minecraft:"),"color600":st.potion_color().map_or(-1,|v|v as i32)}));
            assert_eq!(
                results.last().unwrap(),
                &expected[index],
                "actual arrow tick: {}",
                id
            );
        }
        std::fs::write(output, serde_json::to_vec_pretty(&results).unwrap()).unwrap();
    }
}
