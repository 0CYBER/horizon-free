//! Arrows over the client's resident scene (`arrows::tick`), for
//! tools/test_arrow_parity.py: one line of state and one of events per operation.
#![forbid(unsafe_code)]
use horizon_client::{
    Result,
    arrows::{
        self, ArrowEvent, ArrowParticle, ArrowScene, ArrowSound, BlockReaction, EntityHit, Pickup,
        Touch,
    },
    assets::Assets,
    blocks::BlockFacts,
    collisions,
    items::ItemStack,
    mobs::Who,
    motion::{LAVA, MotionResources, WATER},
    projectiles::{Hit, Projectile, ProjectileKind},
    world::World,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, Write},
    path::PathBuf,
};
fn number(v: &Value) -> f64 {
    f64::from_bits(u64::from_str_radix(v.as_str().unwrap(), 16).unwrap())
}
fn vector(v: &Value) -> Vec3 {
    Vec3::new(number(&v[0]), number(&v[1]), number(&v[2]))
}
fn bits(v: Vec3) -> String {
    format!(
        "{:016x},{:016x},{:016x}",
        v.x.to_bits(),
        v.y.to_bits(),
        v.z.to_bits()
    )
}
fn seed(v: &Value) -> i64 {
    v.as_str().unwrap().parse().unwrap()
}
fn particle(k: ArrowParticle) -> &'static str {
    match k {
        ArrowParticle::Bubble => "bubble",
        ArrowParticle::Crit => "crit",
        ArrowParticle::Splash => "splash",
    }
}
pub fn main() -> Result<()> {
    let args: Vec<_> = crate::args().skip(1).collect();
    if args.len() != 3 {
        return Err("usage: arrow_probe RESOURCES FIXTURE_DIRECTORY --describe|REFERENCE".into());
    }
    let root = PathBuf::from(&args[0]);
    let dir = PathBuf::from(&args[1]);
    let assets = Assets::load(&root)?;
    let render = assets.reload(&horizon_assets::resource_source::ResourceRoot::directory(
        root.to_path_buf(),
    ))?;
    let mut scene = World::test_scene(&assets, &render, 1)?;
    fs::write(
        dir.join("scene.json"),
        serde_json::to_vec(
            &serde_json::json!({"radius":1,"resident_chunks":scene.chunks.len(),"model_gallery":render.model_gallery}),
        )?,
    )?;
    if args[2] == "--describe" {
        return Ok(());
    }
    let binding = collisions::load(&root, &assets.registry)?;
    let motion = MotionResources::load(&root, &assets)?;
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let side = &args[2];
    let mut out = std::io::BufWriter::new(fs::File::create(dir.join(format!("rust-{side}.txt")))?);
    let mut level_random = LegacyRandom::new(0);
    for line in std::io::BufReader::new(fs::File::open(dir.join("inputs.txt"))?).lines() {
        let f: Value = serde_json::from_str(&line?)?;
        let kind = ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: f["crit"].as_bool().unwrap(),
            effect: None,
        };
        let mut arrow = Projectile::new(kind, vector(&f["position"]), None)
            .with_entity_random(EntityRandom::own(LegacyRandom::new(seed(&f["seed"]))));
        arrow.velocity = vector(&f["velocity"]);
        arrow.arrow.as_mut().unwrap().no_physics = f["no_physics"].as_bool().unwrap();
        // ProjectileWeaponItem.useAmmo's stack, intangible when no ammo was used.
        arrow.arrow.as_mut().unwrap().set_item(&arrows::drawn_ammo(
            &ItemStack::new("minecraft:arrow", 1),
            f["intangible"].as_bool().unwrap(),
        ));
        // The weapon it was shot from (`AbstractArrow.firedFromWeapon`), as
        // `item[;enchantment:level...]`, for the hit-block event.
        if let Some(spec) = f["weapon"].as_str() {
            let mut parts = spec.split(';');
            let mut weapon = ItemStack::new(parts.next().unwrap(), 1);
            for part in parts {
                let (name, level) = part.rsplit_once(':').unwrap();
                weapon
                    .data_mut()
                    .enchantments
                    .push((name.into(), level.parse().unwrap()));
            }
            arrow.arrow.as_mut().unwrap().fired_from_weapon = Some(weapon);
        }
        // The entities in the way: their boxes, whether they take the damage,
        // and (for the owner-tree cases) who rides whom. The legacy `target`
        // op is the single member 2 with no mount and no owner.
        struct Member {
            id: u32,
            bounds: Aabb,
            takes: bool,
            mount: Option<u32>,
        }
        let mut members: Vec<Member> = Vec::new();
        let mut tree_owner: Option<u32> = None;
        for op in f["ops"].as_array().unwrap() {
            let mut events = Vec::new();
            let mut touched = "-".to_string();
            match op["mode"].as_str().unwrap() {
                "tick" => {
                    // The game's part of an entity hit: the damage it deals
                    // (recorded after the tick's own events).
                    let mut hurt = None;
                    if !arrow.arrow.as_ref().unwrap().removed {
                        let no_rain = |_| false;
                        let view = ArrowScene {
                            world: &scene,
                            registry: &assets.registry,
                            facts: &facts,
                            collision: &binding,
                            fluids: &motion.fluids,
                            loop_context: crate::test_resources::server_loop_context(),
                            raining: &no_rain,
                            mob_griefing: true,
                            tnt_explodes: true,
                            mob_hooks: None,
                            owners: &(),
                            can_harm_player: &(),
                            border: None,
                            portals: None,
                        };
                        let targets: Vec<_> =
                            members.iter().map(|m| (Who::Mob(m.id), m.bounds)).collect();
                        // With a tree, hand the ticker the owner's same-root
                        // members (`Entity.getRootVehicle` over the fixture's
                        // mount links, cycle-safe) the way the game's
                        // `thrown_ridden` does; without one, `tick` keeps the
                        // legacy owner-box walk.
                        let hit = if let Some(owner_id) = tree_owner {
                            let root = |mut id: u32| {
                                let mut seen = Vec::new();
                                loop {
                                    if seen.contains(&id) {
                                        break id;
                                    }
                                    seen.push(id);
                                    match members.iter().find(|m| m.id == id).and_then(|m| m.mount)
                                    {
                                        Some(mount) => id = mount,
                                        None => break id,
                                    }
                                }
                            };
                            let owner_root = root(owner_id);
                            let tree: Vec<&Member> = members
                                .iter()
                                .filter(|m| root(m.id) == owner_root)
                                .collect();
                            let owner_who: Vec<Who> = tree.iter().map(|m| Who::Mob(m.id)).collect();
                            let owner_boxes: Vec<Aabb> = tree.iter().map(|m| m.bounds).collect();
                            arrows::tick_tree(&mut arrow, &view, &targets, &owner_who, &owner_boxes)
                                .1
                        } else {
                            arrows::tick(&mut arrow, &view, &targets).1
                        };
                        if let Hit::Entity { who, .. } = hit
                            && let Some(m) = members.iter().find(|m| Who::Mob(m.id) == who)
                        {
                            let damage = arrow.arrow_damage();
                            let events = arrow.arrow.as_ref().unwrap().events.len();
                            hurt = Some((events, damage, m.id));
                            let outcome = if m.takes {
                                EntityHit::Hurt
                            } else {
                                EntityHit::Refused
                            };
                            arrows::finish_entity_hit(&mut arrow, &view, outcome);
                        }
                    }
                    let a = arrow.arrow.as_mut().unwrap();
                    let (drop_at, dropped) = (arrow.position, a.pickup_item.count);
                    let raised = std::mem::take(&mut a.events);
                    let count = raised.len();
                    for (i, event) in raised.into_iter().map(Some).chain([None]).enumerate() {
                        if let Some((at, damage, id)) = hurt
                            && at == i
                        {
                            events.push(format!("hurt {id} {:08x}", damage.to_bits()));
                        }
                        let Some(event) = event else {
                            debug_assert_eq!(i, count);
                            break;
                        };
                        match event {
                            ArrowEvent::Particle {
                                kind,
                                position,
                                velocity,
                            } => events.push(format!(
                                "particle {} {} {}",
                                particle(kind),
                                bits(position),
                                bits(velocity)
                            )),
                            ArrowEvent::PotionPuff { id, color } => {
                                events.push(format!("potion-puff {id} {color:08x}"))
                            }
                            ArrowEvent::Sound {
                                sound,
                                volume,
                                pitch,
                            } => events.push(format!(
                                "sound {} {:08x} {:08x}",
                                match sound {
                                    ArrowSound::HitGround => "hit",
                                    ArrowSound::CrossbowHit => "crossbow_hit",
                                    ArrowSound::Splash => "splash",
                                    ArrowSound::Extinguish => "extinguish",
                                    ArrowSound::TridentHitGround => "trident_hit_ground",
                                    ArrowSound::TridentHit => "trident_hit",
                                },
                                volume.to_bits(),
                                pitch.to_bits()
                            )),
                            ArrowEvent::BubbleColumnParticles { pos } => {
                                for _ in 0..2 {
                                    let x = f64::from(pos.x) + level_random.next_double();
                                    let z = f64::from(pos.z) + level_random.next_double();
                                    let at = Vec3::new(x, f64::from(pos.y + 1), z);
                                    events.push(format!(
                                        "sent splash {} {} {:016x}",
                                        bits(at),
                                        bits(Vec3::ZERO),
                                        1.0f64.to_bits()
                                    ));
                                    let x = f64::from(pos.x) + level_random.next_double();
                                    let z = f64::from(pos.z) + level_random.next_double();
                                    let at = Vec3::new(x, f64::from(pos.y + 1), z);
                                    events.push(format!(
                                        "sent bubble {} {} {:016x}",
                                        bits(at),
                                        bits(Vec3::new(0.0, 0.01, 0.0)),
                                        0.2f64.to_bits()
                                    ));
                                }
                            }
                            ArrowEvent::Block { pos, reaction, .. } => match reaction {
                                BlockReaction::PrimeTnt => {
                                    // TntBlock.prime: PrimedTnt draws its push from the
                                    // level random, then removeBlock(pos, false).
                                    let _ = level_random.next_double();
                                    let at = Vec3::new(
                                        f64::from(pos.x) + 0.5,
                                        f64::from(pos.y),
                                        f64::from(pos.z) + 0.5,
                                    );
                                    events.push(format!("spawn tnt {} 80", bits(at)));
                                    events.push(format!(
                                        "sound tnt_primed {:08x} {:08x}",
                                        1.0f32.to_bits(),
                                        1.0f32.to_bits()
                                    ));
                                    events.push("prime-event".into());
                                    let air =
                                        assets.registry.default_state("minecraft:air").unwrap();
                                    scene.set(pos.x, pos.y, pos.z, air)?;
                                    events.push(format!(
                                        "write {},{},{} {} 3",
                                        pos.x, pos.y, pos.z, air.0
                                    ));
                                }
                                BlockReaction::Light(lit) | BlockReaction::LightCandle(lit) => {
                                    scene.set(pos.x, pos.y, pos.z, lit)?;
                                    events.push(format!(
                                        "write {},{},{} {} 11",
                                        pos.x, pos.y, pos.z, lit.0
                                    ));
                                }
                                // No scenario burns an arrow in powder snow or a cauldron.
                                BlockReaction::PutOut => {
                                    events.push(format!("put-out {},{},{}", pos.x, pos.y, pos.z))
                                }
                            },
                            ArrowEvent::HitBlock { pos, weapon, .. } => events.push(format!(
                                "hit-block {} {} {} {}",
                                pos.x, pos.y, pos.z, weapon.item
                            )),
                            ArrowEvent::SplashEvent => events.push("splash-event".into()),
                            ArrowEvent::ShootEvent => events.push("shoot-event".into()),
                            ArrowEvent::Drop => events.push(format!(
                                "drop {} {dropped}",
                                bits(Vec3::new(
                                    drop_at.x,
                                    drop_at.y + f64::from(0.1f32),
                                    drop_at.z
                                ))
                            )),
                        }
                    }
                }
                "target" => {
                    // EntityDimensions.scalable(0.6, 1.8).makeBoundingBox.
                    let at = vector(&op["position"]);
                    let w = f64::from(0.6f32) / 2.0;
                    let h = f64::from(1.8f32);
                    let b = Aabb::new(
                        Vec3::new(at.x - w, at.y, at.z - w),
                        Vec3::new(at.x + w, at.y + h, at.z + w),
                    );
                    members.push(Member {
                        id: 2,
                        bounds: b,
                        takes: op["takes"].as_bool().unwrap(),
                        mount: None,
                    });
                }
                // The owner's root-vehicle tree: members with their mount
                // links, and the arrow's owner kept for the flight.
                "tree" => {
                    members.clear();
                    for mem in op["members"].as_array().unwrap() {
                        let at = vector(&mem["position"]);
                        let w = f64::from(0.6f32) / 2.0;
                        let h = f64::from(1.8f32);
                        let b = Aabb::new(
                            Vec3::new(at.x - w, at.y, at.z - w),
                            Vec3::new(at.x + w, at.y + h, at.z + w),
                        );
                        members.push(Member {
                            id: mem["id"].as_u64().unwrap() as u32,
                            bounds: b,
                            takes: mem["takes"].as_bool().unwrap(),
                            mount: mem["mount"].as_u64().map(|n| n as u32),
                        });
                    }
                    let owner_id = op["owner"].as_u64().unwrap() as u32;
                    tree_owner = Some(owner_id);
                    arrow.owner = Some(Who::Mob(owner_id));
                    arrow
                        .arrow
                        .as_mut()
                        .unwrap()
                        .set_owner(Some(Who::Mob(owner_id)));
                }
                "block" => {
                    let p = &op["position"];
                    let mut state = assets
                        .registry
                        .default_state(op["name"].as_str().unwrap())
                        .ok_or("missing fixture block")?;
                    if let Some(properties) = op["properties"].as_object() {
                        let mut definition = assets.registry.state(state).unwrap().clone();
                        for (name, value) in properties {
                            definition
                                .properties
                                .insert(name.clone(), value.as_str().unwrap().into());
                        }
                        state = assets
                            .registry
                            .id(&definition)
                            .ok_or("missing fixture state")?;
                    }
                    scene.set(
                        p[0].as_i64().unwrap() as i32,
                        p[1].as_i64().unwrap() as i32,
                        p[2].as_i64().unwrap() as i32,
                        state,
                    )?;
                }
                "velocity" => arrow.velocity = vector(&op["value"]),
                "ignite" => arrow
                    .arrow
                    .as_mut()
                    .unwrap()
                    .ignite_for_seconds(f32::from_bits(
                        u32::from_str_radix(op["value"].as_str().unwrap(), 16).unwrap(),
                    )),
                "level_seed" => level_random.set_seed(seed(&op["value"])),
                "owner" => arrow
                    .arrow
                    .as_mut()
                    .unwrap()
                    .set_owner(match op["value"].as_str() {
                        Some("player") => Some(Who::Player),
                        Some("mob") => Some(Who::Mob(1)),
                        _ => None,
                    }),
                "pickup" => {
                    arrow.arrow.as_mut().unwrap().pickup =
                        Pickup::from_byte(op["value"].as_i64().unwrap())
                }
                // The game's touch: the inventory takes the arrow unless full,
                // and a creative player takes it anyway.
                "touch" => {
                    let creative = op["creative"].as_bool().unwrap();
                    let full = op["inventory"] == "full";
                    let a = arrow.arrow.as_mut().unwrap();
                    let (taken, arrows) = match a.player_touch(creative) {
                        Touch::Ignore => (false, 0),
                        Touch::Take => (true, 0),
                        Touch::Give(_) => (!full || creative, u32::from(!full)),
                    };
                    if taken {
                        a.removed = true;
                    }
                    touched = format!("{taken} {arrows}");
                }
                other => return Err(format!("unknown operation {other}").into()),
            }
            let a = arrow.arrow.as_ref().unwrap();
            writeln!(
                out,
                "arrow {} {} {:08x} {:08x} {} {} {} {} {} {} {} {} {} {:016x} {:016x} {} {} {} {:016x} {}",
                bits(arrow.position),
                bits(arrow.velocity),
                arrow.pitch.to_bits(),
                arrow.yaw.to_bits(),
                a.in_ground,
                a.in_ground_time,
                a.life,
                a.shake,
                a.last_state.map_or("none".into(), |s| s.0.to_string()),
                a.fire_ticks,
                a.was_touching_water,
                a.was_eye_in_water,
                a.first_tick,
                a.fluids.fluid_height(&Tags, WATER).to_bits(),
                a.fluids.fluid_height(&Tags, LAVA).to_bits(),
                a.removed,
                arrow.critical(),
                arrow.left_owner,
                a.fall_distance.to_bits(),
                bits(arrow.previous)
            )?;
            writeln!(out, "events {}", events.join(" | "))?;
            let a = arrow.arrow.as_ref().unwrap();
            let intangible = a
                .pickup_item
                .data()
                .and_then(|d| d.other(arrows::INTANGIBLE))
                .is_some();
            writeln!(out, "pickup {} {intangible} {touched}", a.pickup.byte())?;
        }
        writeln!(out, "end")?;
    }
    Ok(())
}
struct Tags;
impl horizon_world::entity_fluid::FluidMembership for Tags {
    fn fluid_in_tag(
        &self,
        kind: horizon_world::fluid::FluidKind,
        tag: horizon_world::entity_fluid::FluidTagId,
    ) -> bool {
        use horizon_world::fluid::FluidKind;
        if tag == WATER {
            matches!(kind, FluidKind::Water | FluidKind::FlowingWater)
        } else {
            matches!(kind, FluidKind::Lava | FluidKind::FlowingLava)
        }
    }
}
