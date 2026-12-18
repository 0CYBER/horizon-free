//! `Player.stabAttack` probe: the Rust side of the spear cases in
//! tools/test_special_attack_parity.py. Each case stabs one target (a
//! redirectable projectile or a pig) with the case's damage through
//! `stab_projectile`/`stab_mob` — the two halves of `stabAttack` — and
//! reports the target's motion and owner, its health, and the attacker's
//! exhaustion, velocity, sprint and weapon wear, as the vanilla oracle
//! reports the real `Player.stabAttack`.
use super::Game;
use horizon_client::first_person::Hand;
use horizon_client::{
    Result,
    item_data::parse_stack,
    mobs::{Mob, Who},
    motion::PlayerMotion,
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::geometry::Vec3;
use serde_json::Value;

fn set_base(player: &mut PlayerMotion, name: &str, value: f64) {
    let key = player.attributes.key(name).expect("attribute key");
    let handle = player
        .attributes
        .get_instance(Some(key))
        .unwrap()
        .expect("attribute instance");
    player
        .attributes
        .edit(&handle, |v, observer| v.set_base_value(value, observer))
        .unwrap();
}

impl Game<'_> {
    pub(super) fn fixture_spear_stab(&mut self, op: &Value) -> Result<Vec<String>> {
        let kind = op["target"].as_str().ok_or("spear stab target missing")?;
        let creative = op["creative"].as_bool().unwrap_or(false);
        let pos = &op["player"];
        let at = Vec3::new(
            pos[0].as_f64().ok_or("spear stab player x")?,
            pos[1].as_f64().ok_or("spear stab player y")?,
            pos[2].as_f64().ok_or("spear stab player z")?,
        );
        let mut player = PlayerMotion::new(self.motion, at)?;
        player.invulnerable = creative;
        player.may_fly = creative;
        player.ground.on_ground = true;
        let motion = &op["motion"];
        player.velocity = Vec3::new(
            motion[0].as_f64().unwrap_or(0.0),
            motion[1].as_f64().unwrap_or(0.0),
            motion[2].as_f64().unwrap_or(0.0),
        );
        if let Some(knockback) = op["knockback"].as_f64() {
            set_base(&mut player, "minecraft:attack_knockback", knockback);
        }
        player.set_sprinting(op["sprint"].as_bool().unwrap_or(false))?;
        self.player = Some(player);
        self.mode = if creative {
            horizon_client::command::args::GameMode::Creative
        } else {
            horizon_client::command::args::GameMode::Survival
        };
        self.creative = creative;
        self.inventory.fill(None);
        self.inventory[self.selected] = parse_stack(op["item"].as_str().unwrap_or("-"))?;
        self.offhand = None;
        self.potions = Default::default();
        self.attack_ticks = op["ticks"].as_i64().unwrap_or(20) as i32;
        self.world.game_time = 100;
        self.yaw = 0.0;
        self.pitch = 0.0;
        self.using = match op["used"].as_str().unwrap_or("none") {
            "main" => Some((self.selected, 0)),
            "off" => Some((super::shield::OFFHAND_SLOT, 0)),
            _ => None,
        };
        let there = Vec3::new(at.x, at.y + 1.0, at.z + 2.5);
        let damage = op["damage"].as_f64().unwrap_or(0.0) as f32;
        let (affected, owner, health, motion) = match kind {
            "pig" => {
                self.mobs.clear();
                self.next_entity += 1;
                let id = self.next_entity;
                let t = self
                    .res
                    .mob_types()
                    .get("minecraft:pig")
                    .cloned()
                    .ok_or("no pig mob type")?;
                let mut mob = Mob::new(id, t, there, 0.0);
                mob.extra.set_body_stack(None);
                for slot in horizon_items::equipment::MAINHAND..=horizon_items::equipment::HEAD {
                    mob.extra.set_slot_stack(slot, None);
                }
                self.mobs.push(mob);
                let hit = self.stab_mob(0, damage, true, true, false, Hand::Main);
                (
                    hit,
                    "-",
                    format!("{:08x}", self.mobs[0].health.to_bits()),
                    "-".to_owned(),
                )
            }
            _ => {
                self.creatures.projectiles.clear();
                let velocity = &op["velocity"];
                let vel = Vec3::new(
                    velocity[0].as_f64().unwrap_or(0.0),
                    velocity[1].as_f64().unwrap_or(0.0),
                    velocity[2].as_f64().unwrap_or(0.0),
                );
                let mut p = match kind {
                    "fireball" => Projectile::fireball(
                        ProjectileKind::LargeFireball { power: 1 },
                        there,
                        Some(Who::Mob(7)),
                        [vel.x, vel.y, vel.z],
                    ),
                    "breeze_wind_charge" => {
                        Projectile::new(ProjectileKind::BreezeWindCharge, there, Some(Who::Mob(7)))
                    }
                    _ => {
                        // wind_charge
                        let mut p =
                            Projectile::new(ProjectileKind::WindCharge, there, Some(Who::Mob(7)));
                        p.no_deflect_ticks = op["no_deflect"].as_u64().unwrap_or(5) as u8;
                        p
                    }
                };
                p.velocity = vel;
                p.id = self.take_entity_id();
                self.creatures.projectiles.push(p);
                let hit = self.stab_projectile(0, true);
                let p = &self.creatures.projectiles[0];
                let owner = match p.owner {
                    Some(Who::Player) => "player",
                    Some(_) => "other",
                    None => "none",
                };
                let motion = format!(
                    "{:016x} {:016x} {:016x}",
                    p.velocity.x.to_bits(),
                    p.velocity.y.to_bits(),
                    p.velocity.z.to_bits()
                );
                (hit, owner, "-".to_owned(), motion)
            }
        };
        let player = self.player.take().ok_or("spear stab player missing")?;
        let durability = self.inventory[self.selected]
            .as_ref()
            .map_or(-1, |s| s.damage as i64);
        Ok(vec![format!(
            "stab {affected} {motion} {owner} {health} {:08x} {:016x} {:016x} {} {durability}",
            player.health.food.exhaustion.to_bits(),
            player.velocity.x.to_bits(),
            player.velocity.z.to_bits(),
            player.sprinting,
        )])
    }
}
