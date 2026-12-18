//! Scoped Player.attack follow-up probe; invoked by the dispenser's headless world.
use super::{
    Game,
    boats::Boat,
    dragon::Dragon,
    minecarts::{CartKind, Minecart},
};
use horizon_client::{
    Result,
    entities::{ArmorStand, ItemFrame, Painting},
    item_data::parse_stack,
    mobs::{Damage, DamageKind, Mob, Who},
    motion::PlayerMotion,
    projectiles::{Hit, Projectile, ProjectileKind},
};
use horizon_core::geometry::Vec3;
use serde_json::Value;

impl Game<'_> {
    pub(super) fn fixture_special_attack(&mut self, op: &Value) -> Result<Vec<String>> {
        let kind = op["target"]
            .as_str()
            .ok_or("special attack target missing")?;
        if kind == "memory" {
            return self.fixture_attack_memory();
        }
        let creative = op["creative"].as_bool().unwrap_or(false);
        let mut player = PlayerMotion::new(self.motion, Vec3::new(0.5, 0.0, -2.0))?;
        player.invulnerable = creative;
        player.may_fly = creative;
        player.ground.on_ground = true;
        player.velocity = Vec3::new(0.1, 0.0, 0.1);
        player.fall_distance = op["fall"].as_f64().unwrap_or(0.0);
        if let Some(damage) = op["attack_damage"].as_f64() {
            let key = player
                .attributes
                .key("minecraft:attack_damage")
                .ok_or("attack damage missing")?;
            let handle = player
                .attributes
                .get_instance(Some(key))
                .map_err(|error| format!("attack damage attribute: {error:?}"))?
                .ok_or("attack damage missing")?;
            player
                .attributes
                .edit(&handle, |value, observer| {
                    value.set_base_value(damage, observer)
                })
                .map_err(|error| format!("attack damage update: {error:?}"))?;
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
        // Every case installed a fresh player attribute map; the previous
        // actor's applied-effect cache must not suppress this actor's modifiers.
        self.potions = Default::default();
        if op["weakness"].as_bool().unwrap_or(false) {
            self.add_player_effect(horizon_client::effects::EffectInstance::new(
                "weakness", 200, 0,
            ));
        }
        self.attack_ticks = op["ticks"].as_i64().unwrap_or(20) as i32;
        self.world.game_time = 100;
        let at = Vec3::new(0.5, 1.0, 0.5);
        let center = match kind {
            "boat" => {
                self.boats.push(Boat::new(1, "oak".into(), at, 0.0));
                self.boats[0].bounds().center()
            }
            "cart" => {
                self.carts.push(Minecart::new(1, CartKind::Rideable, at));
                self.carts[0].bounds().center()
            }
            "stand" => {
                let mut stand = ArmorStand::new(1, Vec3::new(0.5, 0.0, 0.5), 0.0);
                stand.last_hit = if op["break"].as_bool().unwrap_or(false) {
                    100
                } else {
                    0
                };
                self.armor_stands.push(stand);
                self.armor_stands[0].bounds().center()
            }
            "dragon" => {
                let mut dragon = Dragon::new(Vec3::ZERO, 0.0, 0);
                for part in &mut dragon.parts {
                    part.0 = Vec3::new(100.0, 100.0, 100.0);
                    part.1 = Vec3::ZERO;
                }
                dragon.parts[0].0 = at;
                dragon.parts[0].1 = at;
                self.dragon.replace(dragon);
                self.special_targets()[0].1.center()
            }
            "painting" => {
                self.paintings.push(Painting {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 1,
                    pos: [0, 1, 0],
                    facing: 2,
                    variant: "minecraft:kebab".into(),
                    width: 1,
                    height: 1,
                    check_interval: 0,
                    size_answer: None,
                });
                let (lo, hi) = self.paintings[0].bounds();
                Vec3::new(
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                )
            }
            "frame" | "fixed_frame" | "filled_frame" => {
                self.item_frames.push(ItemFrame {
                    attachment_lifetime: Default::default(),
                    join: Default::default(),
                    id: 1,
                    pos: [0, 1, 0],
                    facing: 2,
                    glow: false,
                    item: if kind == "filled_frame" {
                        Some(horizon_client::items::ItemStack::new("minecraft:stone", 1))
                    } else {
                        None
                    },
                    rotation: 0,
                    drop_chance: 1.0,
                    fixed: kind == "fixed_frame",
                    invisible: false,
                    check_interval: 0,
                    custom_name: None,
                    random: horizon_core::random::EntityRandom::own(
                        horizon_core::random::LegacyRandom::new(0),
                    ),
                    size_answer: None,
                });
                let (lo, hi) = self.item_frames[0].bounds();
                Vec3::new(
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                )
            }
            _ => return Err(format!("unknown special attack target {kind}").into()),
        };
        let eye = self.eye_position().ok_or("special attack player missing")?;
        let dx = center.x - eye[0];
        let dy = center.y - eye[1];
        let dz = center.z - eye[2];
        self.yaw = (-dx).atan2(dz).to_degrees() as f32;
        self.pitch = (-dy).atan2((dx * dx + dz * dz).sqrt()).to_degrees() as f32;
        // A prior living target distinguishes a cleared record from no write.
        self.combat.last_hurt_mob = Some((99, 31));
        self.player.as_mut().unwrap().health.tick_count = 42;
        self.attack();
        let memory = match self.combat.last_hurt_mob {
            Some((99, at)) => format!("previous:{at}"),
            Some((1, at)) => format!("stand:{at}"),
            Some((id, _)) => return Err(format!("unexpected target {id}").into()),
            None => "none".into(),
        };
        // A ray miss must not pass as an accepted hit with an unchanged cost.
        let accepted = match kind {
            "boat" => Some(self.boats.first().is_none_or(|b| b.hurt_time > 0)),
            "cart" => Some(self.carts.first().is_none_or(|c| c.hurt_time > 0)),
            "stand" => Some(
                self.armor_stands
                    .first()
                    .is_none_or(|s| !op["break"].as_bool().unwrap_or(false) && s.last_hit == 100),
            ),
            "dragon" => Some(self.dragon.as_ref().is_some_and(|d| d.health < 200.0)),
            _ => None,
        };
        let outcome = accepted.map_or("control", |hit| if hit { "accepted" } else { "unchanged" });
        let player = self.player.take().ok_or("special attack player missing")?;
        let durability = self.inventory[self.selected]
            .as_ref()
            .map_or(-1, |s| s.damage as i64);
        Ok(vec![format!(
            "special {outcome} {:08x} {:016x} {:016x} {} {} {memory} {durability}",
            player.health.food.exhaustion.to_bits(),
            player.velocity.x.to_bits(),
            player.velocity.z.to_bits(),
            player.sprinting,
            self.attack_ticks
        )])
    }

    /// A mob's real attack and projectile paths, read back via LivingRef.
    fn fixture_attack_memory(&mut self) -> Result<Vec<String>> {
        let zombie = self
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        for id in 11..=13 {
            self.mobs.push(Mob::new(
                id,
                zombie.clone(),
                Vec3::new(f64::from(id), 64.0, 0.0),
                0.0,
            ));
        }
        let entity = self.entity(11).ok_or("missing attacker")?;
        let attacker = self.mob(entity).unwrap();
        let living = self.living(entity).unwrap();
        let first = self.living(self.entity(12).unwrap()).unwrap();
        let mut trace = String::from("special memory");
        let mut record = |game: &Self| {
            use std::fmt::Write;
            match living.last_hurt_mob(game) {
                Some((target, at)) => write!(trace, " {}:{at}", target.id()).unwrap(),
                None => trace.push_str(" none"),
            }
        };
        for tick in [31, 32] {
            self.mobs[0].age = tick;
            assert!(self.mob_attack(attacker, first));
            record(self);
        }
        self.mobs[0].age = 33;
        let mut thorns = Damage::mob(11, [11.0, 64.0, 0.0]);
        thorns.kind = DamageKind::Thorns;
        assert!(self.mob_hits_mob(13, 1.0, thorns));
        record(self);
        let arrow = ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        };
        let at = Vec3::new(13.0, 64.0, 0.0);
        self.mobs[2].invulnerable_flag = true;
        self.boats.push(Boat::new(14, "oak".into(), at, 0.0));
        for (tick, kind, id) in [
            (34, arrow.clone(), 13),
            (35, ProjectileKind::Trident { critical: false }, 12),
            (36, ProjectileKind::WindCharge, 12),
            (37, arrow, 14),
        ] {
            self.mobs[0].age = tick;
            let mut shot = Projectile::new(kind, at, Some(Who::Mob(11)));
            shot.velocity = Vec3::new(1.0, 0.0, 0.0);
            self.projectile_hit(
                &shot,
                Hit::Entity {
                    who: Who::Mob(id),
                    at,
                },
            )?;
            record(self);
        }
        Ok(vec![trace])
    }
}

#[cfg(test)]
mod tests {
    /// Invoke the actual attack methods in an empty scratch Game, without
    /// starting a server, opening a world or entering the game loop.
    #[test]
    #[ignore = "needs prepared resources and HORIZON_SPECIAL_ATTACK_CASES=INPUT,OUTPUT"]
    fn special_attack_cases_without_world_startup() {
        let spec = std::env::var("HORIZON_SPECIAL_ATTACK_CASES").expect("case paths required");
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.dispense_fixture(&spec).unwrap();
    }
}
