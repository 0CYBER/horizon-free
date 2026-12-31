//! Server-side fishing logic: casting, open water, catchingFish timers,
//! hook ticking, entity hooking/deflection, and catch retrieval.

use super::{
    EntityCollision, FishingHost, Hook, HookMedium, SIZE, State, bounds, entity_hit_margin,
    first_entity_hit, hook_block_hit, hook_border_stop, lifting_surface, lure_wait,
    minecart_hook_targets, pull_hooked, pull_item, rebound, synchronized_random,
};
use crate::dim::Dim;
use horizon_client::advancements::EntityView;
use horizon_client::{
    blocks::Fluid, collisions::SceneCollisions, items::ItemStack, mobs::Who,
    particles::ParticleType, projectiles::Hit,
};
use horizon_core::{
    geometry::{Aabb, Vec3, trig},
    nbt::Tag,
    position::BlockPos,
    random::RandomSource,
};

/// `Entity.saveWithoutId` of the bobber `h`: `FishingHook.addAdditionalSaveData`
/// adds nothing, so its compound is the common entity fields alone.
pub fn hook_nbt<H: FishingHost + ?Sized>(h_host: &H, h: &Hook) -> Tag {
    let raw = h_host.persist_raw(h.id);
    let mut tag = horizon_client::entity_nbt::entity_base_tag(
        "minecraft:fishing_bobber",
        h.position,
        h.velocity,
        [0.0; 2],
        h.uuid,
        raw,
    );
    if let Tag::Compound(map) = &mut tag {
        map.remove(&"Rotation".into());
        map.remove(&"fall_distance".into());
        map.insert("Fire".into(), Tag::Short(h.base.fire_ticks as i16));
        map.insert("OnGround".into(), Tag::Byte(i8::from(h.on_ground)));
        map.insert(
            "Invulnerable".into(),
            Tag::Byte(i8::from(h.base.invulnerable)),
        );
        for (key, flag) in [
            ("Silent", h.base.silent),
            ("Glowing", h.base.glowing),
            ("NoGravity", h.base.no_gravity),
        ] {
            if flag {
                map.insert(key.into(), Tag::Byte(1));
            } else {
                map.remove(&key.into());
            }
        }
    }
    tag
}

/// `instanceof FishingRodItem`: vanilla's rod, or a content mod's item
/// copied from it, which casts, floats and reels in as vanilla's does.
pub fn is_rod<H: FishingHost + ?Sized>(h: &H, stack: &ItemStack) -> bool {
    h.items()
        .get(&stack.item)
        .is_some_and(|i| i.is("minecraft:fishing_rod"))
}

/// Whether `stack` acts as a cast fishing rod (`fishing_rod_cast`).
pub fn can_cast_rod<H: FishingHost + ?Sized>(h: &H, stack: &ItemStack) -> bool {
    h.stack_can_cast_rod(stack, is_rod(h, stack))
}

pub fn holds_rod<H: FishingHost + ?Sized>(h: &H) -> bool {
    h.held().is_some_and(|s| can_cast_rod(h, s)) || h.offhand().is_some_and(|s| can_cast_rod(h, s))
}

/// `FishingRodItem.use`.
pub fn use_fishing_rod<H: FishingHost + ?Sized>(h: &mut H, stack: &ItemStack) -> bool {
    if !is_rod(h, stack) {
        return false;
    }
    if h.player().is_some()
        && let Some((uuid, name)) = h.lan_acting_identity()
    {
        let state = match h.hook_slot().as_ref() {
            None => 0,
            Some(hook) if matches!(hook.state, State::Hooked(_)) => 4,
            Some(hook) if hook.nibble > 0 => 2,
            Some(_) => 3,
        };
        let mut cancel = false;
        h.native_player_fish(uuid, &name, state, &mut cancel);
        if cancel {
            return true;
        }
    }
    let Some((at, eye)) = h.player().map(|p| {
        (
            [p.position.x, p.position.y, p.position.z],
            Vec3::new(
                p.position.x,
                p.position.y + f64::from(p.dimensions.eye_height),
                p.position.z,
            ),
        )
    }) else {
        return false;
    };
    if h.hook_slot().is_some() {
        let damage = h.retrieve_hook(stack);
        h.damage_held_in_acting_slot(damage);
        let pitch = 0.4 / (h.world_mut().random.next_float() * 0.4 + 0.8);
        h.play_audio(
            "minecraft:entity.fishing_bobber.retrieve",
            Some(at),
            1.0,
            pitch,
        );
        if let Some(rod) = h.held().cloned() {
            h.use_vibration(&rod, "minecraft:item_interact_finish");
        }
    } else {
        let pitch = 0.4 / (h.world_mut().random.next_float() * 0.4 + 0.8);
        h.play_audio(
            "minecraft:entity.fishing_bobber.throw",
            Some(at),
            0.5,
            pitch,
        );
        let id = h.next_entity_inc();
        let place = h.hit_place(Some(at));
        let rotation = h.yaw_pitch();
        let mut level_random = h.world().random.clone();
        let mut entity_random = h.player().unwrap().random.clone();
        let hook = Hook::cast(
            id,
            eye,
            &place,
            rotation,
            h.world_enchantments(),
            stack,
            &mut level_random,
            &mut entity_random,
        );
        h.world_mut().random = level_random;
        if let Some(p) = h.player_mut() {
            p.random = entity_random;
        }
        h.install_fishing_hook(hook);
        h.award_used_stat(&stack.item, 1);
        h.use_vibration(stack, "minecraft:item_interact_start");
    }
    h.swing_arm();
    true
}

/// `Entity.getRootVehicle` of the entity `own_id` riding `vehicle`.
pub fn hook_root_vehicle<H: FishingHost + ?Sized>(h: &H, own_id: u32, vehicle: Option<u32>) -> u32 {
    let bound = h.root_vehicle_bound();
    let (mut root, mut next) = (own_id, vehicle.or_else(|| h.hook_direct_vehicle(own_id)));
    for _ in 0..=bound {
        let Some(v) = next else { break };
        root = v;
        next = h.hook_direct_vehicle(v);
    }
    root
}

/// Whether `reach` touches the angler or a pickable entity `in_tree`
/// (`ItemEntity` is not pickable).
pub fn hook_tree_near<H: FishingHost + ?Sized>(
    h: &H,
    reach: Aabb,
    in_tree: &impl Fn((u32, Option<u32>)) -> bool,
) -> bool {
    let acting = h.lan_acting();
    h.player_bounds().is_some_and(|b| b.intersects(reach))
        || h.mobs()
            .iter()
            .any(|m| m.alive() && m.bounds().intersects(reach) && in_tree((m.id, m.extra.mount)))
        || h.hook_targets()
            .iter()
            .any(|t| t.conn != acting && t.bounds.intersects(reach) && in_tree((t.id, None)))
        || h.armor_stands().iter().any(|a| {
            a.health > 0.0
                && !a.marker
                && a.bounds().intersects(reach)
                && in_tree((a.id, a.vehicle))
        })
        || h.boats()
            .iter()
            .any(|b| b.bounds().intersects(reach) && in_tree((b.id, None)))
        || h.carts()
            .iter()
            .any(|c| c.bounds().intersects(reach) && in_tree((c.id, None)))
        || h.tnts()
            .iter()
            .any(|t| t.id != 0 && t.bounds().intersects(reach) && in_tree((t.id, None)))
}

/// Runs in the hook's level. `home` is the owner's.
pub fn retrieve_hook_extracted<H: FishingHost + ?Sized>(
    h: &mut H,
    rod: &ItemStack,
    hook: &mut Hook,
    home: Dim,
) -> u32 {
    let Some(owner) = h.player().map(|p| p.position) else {
        return 0;
    };
    let mut damage = 0;
    if let State::Hooked(id) = hook.state {
        let d = Vec3::new(
            owner.x - hook.position.x,
            owner.y - hook.position.y,
            owner.z - hook.position.z,
        );
        let pulled = |v: Vec3| pull_hooked(v, hook.position, owner);
        let mut hooked_item = false;
        if let Some(m) = h.mob_mut_find(id) {
            m.velocity = pulled(m.velocity);
        } else if let Some(item) = h.dropped_mut_find(id) {
            pull_item(item, Vec3::new(d.x * 0.1, d.y * 0.1, d.z * 0.1));
            hooked_item = true;
        } else if let Some(t) = h.tnt_mut_find(id) {
            t.velocity = pulled(t.velocity);
        } else if let Some(a) = h.armor_stand_mut_find(id) {
            a.velocity = pulled(a.velocity);
        } else if let Some(i) = h.boats().iter().position(|b| b.id == id) {
            h.update_boat(i, |b| b.velocity = pulled(b.velocity));
        } else if let Some(i) = h.carts().iter().position(|c| c.id == id) {
            h.update_cart(i, |c| c.velocity = pulled(c.velocity));
        } else if h.hook_targets().iter().any(|t| t.id == id) {
            h.push_hook_pull(id, Vec3::new(d.x * 0.1, d.y * 0.1, d.z * 0.1));
        }
        if let Some((hooked, stack)) = h.hooked_entity_view(id) {
            h.trigger_fishing_rod_hooked(rod, &hooked, stack.as_ref(), &[]);
        }
        damage = if hooked_item { 3 } else { 5 };
    } else if hook.nibble > 0 {
        let biome = h.biome_name_at(hook.position);
        let owner_luck = h
            .player_mut()
            .and_then(|p| p.attribute("minecraft:luck").ok())
            .unwrap_or(0.0) as f32;
        let luck = hook.luck as f32 + owner_luck;
        let Some(items) = h.roll_fishing_catch(
            hook.position,
            luck,
            biome.as_deref(),
            hook.open_water,
            hook.medium.as_ref(),
        ) else {
            return damage;
        };
        let (mut caught, emptied): (Vec<ItemStack>, Vec<ItemStack>) = items
            .into_iter()
            .map(|stack| horizon_client::structure_blocks::loot_item_with_components(&stack))
            .partition(|stack| stack.count > 0);
        let mut rod_damage = if hook.on_ground { 2 } else { 1 };
        if let Some(player) = h.lan_acting_uuid()
            && mod_api::__private::listened(mod_api::HookId::ItemFished)
        {
            let fished = mod_api::ItemFished::from(mod_api::__private::built::ItemFished {
                hook: hook.id,
                position: [hook.position.x, hook.position.y, hook.position.z],
            });
            let mut cancel = false;
            let entity_id = h.own_entity_id();
            h.native_item_fished(
                player,
                entity_id,
                &fished,
                &mut caught,
                &mut rod_damage,
                &mut cancel,
            );
            if cancel {
                return rod_damage.max(0) as u32;
            }
        }
        let bobber = EntityView {
            kind: "minecraft:fishing_bobber".into(),
            position: [hook.position.x, hook.position.y, hook.position.z],
            on_ground: hook.on_ground,
            fishing_open_water: Some(hook.open_water),
            ..Default::default()
        };
        h.trigger_fishing_rod_hooked(rod, &bobber, None, &caught);
        h.apply_fishing_provenance(&mut caught, bobber.position.map(|v| v.floor() as i32));
        for item in caught.iter().map(Some).chain(emptied.iter().map(|_| None)) {
            if let Some(item) = item {
                let (dx, dy, dz) = (
                    owner.x - hook.position.x,
                    owner.y - hook.position.y,
                    owner.z - hook.position.z,
                );
                let v = [
                    dx * 0.1,
                    dy * 0.1 + (dx * dx + dy * dy + dz * dz).sqrt().sqrt() * 0.08,
                    dz * 0.1,
                ];
                h.spawn_item(
                    item.clone(),
                    [hook.position.x, hook.position.y, hook.position.z],
                    v,
                    0,
                );
            }
            let xp = hook.random.next_int_bound(6).unwrap_or(0) as u32 + 1;
            let pos = [owner.x, owner.y + 0.5, owner.z + 0.5];
            h.add_orb_in_dim(home, pos, xp);
            let is_fish = item.is_some_and(|item| {
                h.res_items()
                    .item_tags
                    .get("minecraft:fishes")
                    .is_some_and(|tag| tag.contains(&*item.item))
            });
            if is_fish {
                h.award_fish_caught_stat(1);
            }
        }
        return rod_damage.max(0) as u32;
    }
    if hook.on_ground {
        damage = 2;
    }
    damage
}

pub fn water_height<H: FishingHost + ?Sized>(h: &H, x: i32, y: i32, z: i32) -> Option<(f32, bool)> {
    let f = h.facts().get(h.world().block(x, y, z));
    if f.fluid != Fluid::Water {
        return None;
    }
    let above = h.facts().get(h.world().block(x, y + 1, z));
    let height = if above.fluid == Fluid::Water {
        1.0
    } else {
        f32::from(f.fluid_level) / 9.0
    };
    Some((height, f.fluid_level == 8 && !f.fluid_falling))
}

/// getOpenWaterTypeForBlock: 0 above water, 1 inside water, 2 invalid.
pub fn open_water_type<H: FishingHost + ?Sized>(h: &H, x: i32, y: i32, z: i32) -> u8 {
    let state = h.world().block(x, y, z);
    let f = h.facts().get(state);
    if h.facts().is_air(state) || &*f.name == "minecraft:lily_pad" {
        return 0;
    }
    if f.fluid == Fluid::Water
        && f.fluid_level == 8
        && !f.fluid_falling
        && !f.full_collision
        && !f.legacy_solid
    {
        1
    } else {
        2
    }
}

/// calculateOpenWater over the 5x4x5 area around the hook.
pub fn calculate_open_water<H: FishingHost + ?Sized>(h: &H, b: [i32; 3]) -> bool {
    let mut previous = 2u8;
    for dy in -1..=2 {
        let mut layer = None;
        for dx in -2..=2 {
            for dz in -2..=2 {
                let t = open_water_type(h, b[0] + dx, b[1] + dy, b[2] + dz);
                layer = Some(match layer {
                    None => t,
                    Some(l) if l == t => l,
                    Some(_) => 2,
                });
            }
        }
        let layer = layer.unwrap_or(2);
        match layer {
            0 if previous == 2 => return false,
            1 if previous == 0 => return false,
            2 => return false,
            _ => {}
        }
        previous = layer;
    }
    true
}

/// `FishingHook.catchingFish`.
pub fn catching_fish<H: FishingHost + ?Sized>(host: &mut H, h: &mut Hook, b: [i32; 3]) {
    let mut speed = 1;
    let above = [b[0], b[1] + 1, b[2]];
    let sky = host.world().light(above[0], above[1], above[2]) >> 4 == 15;
    if h.random.next_float() < 0.25
        && host.is_raining_at(BlockPos::new(above[0], above[1], above[2]))
    {
        speed += 1;
    }
    if h.random.next_float() < 0.5 && !sky {
        speed -= 1;
    }
    let at = [h.position.x, h.position.y, h.position.z];
    if h.nibble > 0 {
        h.nibble -= 1;
        if h.nibble <= 0 {
            h.time_until_lured = 0;
            h.time_until_hooked = 0;
        }
    } else if h.time_until_hooked > 0 {
        h.time_until_hooked -= speed;
        if h.time_until_hooked > 0 {
            h.fish_angle += h.random.triangle(0.0, 9.188) as f32;
            let angle = h.fish_angle * (std::f64::consts::PI / 180.0) as f32;
            let (sin, cos) = (trig::sin(f64::from(angle)), trig::cos(f64::from(angle)));
            let distance = h.time_until_hooked as f32 * 0.1;
            let fish = [
                h.position.x + f64::from(sin * distance),
                f64::from(h.position.y.floor() as f32 + 1.0),
                h.position.z + f64::from(cos * distance),
            ];
            if water_block(host, fish) {
                if h.random.next_float() < 0.15 {
                    let spread = [f64::from(sin), 0.1, f64::from(cos)];
                    let at = [fish[0], fish[1] - f64::from(0.1f32), fish[2]];
                    host.send_particles(ParticleType::Bubble, at, spread, 0.0, 1);
                }
                let (x, z) = (sin * 0.04, cos * 0.04);
                for side in [1.0f32, -1.0] {
                    let spread = [f64::from(z * side), 0.01, f64::from(-x * side)];
                    host.send_particles(ParticleType::Fishing, fish, spread, 1.0, 0);
                }
            }
        } else {
            if let Some((uuid, name)) = host.lan_acting_identity() {
                let mut cancel = false;
                host.native_player_fish(uuid, &name, 1, &mut cancel);
                if cancel {
                    h.time_until_lured = 0;
                    h.time_until_hooked = 0;
                    return;
                }
            }
            let pitch = 1.0 + (h.random.next_float() - h.random.next_float()) * 0.4;
            host.play_audio(
                "minecraft:entity.fishing_bobber.splash",
                Some(at),
                0.25,
                pitch,
            );
            let at = [h.position.x, h.position.y + 0.5, h.position.z];
            let count = (1.0 + SIZE as f32 * 20.0) as u32;
            let spread = [SIZE, 0.0, SIZE];
            for kind in [ParticleType::Bubble, ParticleType::Fishing] {
                host.send_particles(kind, at, spread, f64::from(0.2f32), count);
            }
            h.trigger_bite(host.world().game_time);
        }
    } else if h.time_until_lured > 0 {
        h.time_until_lured -= speed;
        let mut tease = 0.15f32;
        if h.time_until_lured < 20 {
            tease += (20 - h.time_until_lured) as f32 * 0.05;
        } else if h.time_until_lured < 40 {
            tease += (40 - h.time_until_lured) as f32 * 0.02;
        } else if h.time_until_lured < 60 {
            tease += (60 - h.time_until_lured) as f32 * 0.01;
        }
        if h.random.next_float() < tease {
            let angle = (h.random.next_float() * 360.0) * (std::f64::consts::PI / 180.0) as f32;
            let distance = h.random.next_float() * 35.0 + 25.0;
            let fish = [
                h.position.x + f64::from(trig::sin(f64::from(angle)) * distance) * 0.1,
                f64::from(h.position.y.floor() as f32 + 1.0),
                h.position.z + f64::from(trig::cos(f64::from(angle)) * distance) * 0.1,
            ];
            if water_block(host, fish) {
                let count = 2 + h.random.next_int_bound(2).unwrap_or(0) as u32;
                let spread = [f64::from(0.1f32), 0.0, f64::from(0.1f32)];
                host.send_particles(ParticleType::Splash, fish, spread, 0.0, count);
            }
        }
        if h.time_until_lured <= 0 {
            h.fish_angle = h.random.next_float() * 360.0;
            h.time_until_hooked = 20 + h.random.next_int_bound(61).unwrap_or(0);
        }
    } else {
        let range = h.medium.as_ref().and_then(|m| m.lure_ticks);
        h.time_until_lured = lure_wait(&mut h.random, range, h.lure);
    }
}

/// `catchingFish`'s check below a fish: the block under it is water.
pub fn water_block<H: FishingHost + ?Sized>(h: &H, fish: [f64; 3]) -> bool {
    let state = h.world().block(
        fish[0].floor() as i32,
        (fish[1] - 1.0).floor() as i32,
        fish[2].floor() as i32,
    );
    &*h.facts().get(state).name == "minecraft:water"
}

pub fn fishing_owner<H: FishingHost + ?Sized>(h: &H, hook: &Hook) -> Option<Vec3> {
    let player = h.player()?;
    (!player.health.dead_or_dying()
        && !h.is_spectator()
        && hook.position.distance_squared(player.position) <= 1024.0)
        .then_some(player.position)
}

pub fn tick_fishing_extracted<H: FishingHost + ?Sized>(host: &mut H, mut h: Hook) -> Option<Hook> {
    h.needs_sync = false;
    let owner = fishing_owner(host, &h)?;
    if !holds_rod(host) {
        return None;
    }
    h.tick_count += 1;
    if host.lan_acting().is_none() && matches!(h.state, State::Flying | State::Hooked(_)) {
        host.refresh_hook_targets();
    }
    h.previous = h.position;
    if h.on_ground {
        h.life += 1;
        if h.life >= 1200 {
            return None;
        }
    } else {
        h.life = 0;
    }
    let b = [
        h.position.x.floor() as i32,
        h.position.y.floor() as i32,
        h.position.z.floor() as i32,
    ];
    let liquid = water_height(host, b[0], b[1], b[2]).map_or(0.0, |w| w.0);
    let medium = if liquid > 0.0 || matches!(h.state, State::Hooked(_)) {
        None
    } else {
        let (id, position) = (h.id, h.position);
        host.hook_slot_mut().put_back(h);
        let medium = host.hook_medium(id, position, Some(owner));
        h = host.hook_slot_mut().extract()?;
        medium
    };
    match &medium {
        Some(m) => {
            h.medium = Some(HookMedium {
                loot_table: m.loot_table.as_ref().map(ToString::to_string),
                lure_ticks: m.lure_ticks,
            })
        }
        None if liquid > 0.0 => h.medium = None,
        None => {}
    }
    let in_water = liquid > 0.0 || medium.is_some();
    match h.state {
        State::Flying => {
            if in_water {
                h.velocity = Vec3::new(h.velocity.x * 0.3, h.velocity.y * 0.2, h.velocity.z * 0.3);
                h.state = State::Bobbing;
                return Some(h);
            }
            let to = h.position.add_vector(h.velocity);
            let block_hit = hook_block_hit(host, h.position, to);
            let block_end = block_hit.map_or(to, |hit| hit.location);
            let border = hook_border_stop(host, h.position, block_end);
            let entity_end = border.map_or(block_end, |b| b.at);
            let block_hit = block_hit.filter(|_| border.is_none());
            let owner = host.lan_acting();
            let hook_owner = host.hook_owner();
            let owner_root = hook_root_vehicle(host, hook_owner.0, hook_owner.1);
            let in_tree = |target: (u32, Option<u32>)| {
                hook_root_vehicle(host, target.0, target.1) == owner_root
            };
            if !h.left_owner {
                let reach = h
                    .bounds()
                    .expand_towards(h.velocity)
                    .inflate(Vec3::new(1.0, 1.0, 1.0));
                h.left_owner = !hook_tree_near(host, reach, &in_tree);
            }
            let left_owner = h.left_owner;
            let shares_root = |target: (u32, Option<u32>)| !left_owner && in_tree(target);
            let guest_vehicle = |conn: Option<u32>| conn.and_then(|c| host.guest_vehicle(c));
            let hit = first_entity_hit(
                h.position,
                entity_end,
                entity_hit_margin(h.tick_count),
                host.mobs()
                    .iter()
                    .filter(|m| m.alive() && !shares_root((m.id, m.extra.mount)))
                    .map(|m| (m.id, m.bounds()))
                    .chain(
                        host.hook_targets()
                            .iter()
                            .filter(|t| {
                                t.conn != owner && !shares_root((t.id, guest_vehicle(t.conn)))
                            })
                            .map(|t| (t.id, t.bounds)),
                    )
                    .chain(
                        host.armor_stands()
                            .iter()
                            .filter(|a| {
                                a.health > 0.0 && !a.marker && !shares_root((a.id, a.vehicle))
                            })
                            .map(|a| (a.id, a.bounds())),
                    )
                    .chain(
                        host.boats()
                            .iter()
                            .filter(|b| !shares_root((b.id, None)))
                            .map(|b| (b.id, b.bounds())),
                    )
                    .chain(minecart_hook_targets(host.carts().iter(), &shares_root))
                    .chain(host.dropped().iter().map(|i| (i.id, i.bounds())))
                    .chain(
                        host.tnts()
                            .iter()
                            .filter(|t| t.id != 0 && !shares_root((t.id, None)))
                            .map(|t| (t.id, t.bounds())),
                    ),
            );
            let impact = match (hit, block_hit) {
                (Some((id, at)), _) => Hit::Entity {
                    who: Who::Mob(id),
                    at,
                },
                (None, Some(hit)) => Hit::Block {
                    pos: [hit.block.x, hit.block.y, hit.block.z],
                    face: hit.direction.normal(),
                    at: hit.location,
                },
                (None, None) => Hit::None,
            };
            let (hook, canceled) = host.fishing_impact(h, impact)?;
            h = hook;
            if let Some((id, _)) = hit.filter(|_| !canceled) {
                let breeze = host
                    .mobs()
                    .iter()
                    .find(|m| m.id == id && m.species() == horizon_client::mobs::Species::Breeze)
                    .map(|m| [m.position.x, m.position.y, m.position.z]);
                match h.hit_entity(id, breeze.is_some()) {
                    EntityCollision::Deflected { first } => {
                        if first {
                            host.play_audio("minecraft:entity.breeze.deflect", breeze, 1.0, 1.0);
                        }
                    }
                    EntityCollision::Hooked => {
                        host.projectile_landed_event(
                            h.id,
                            Some(Who::Player),
                            [h.position.x, h.position.y, h.position.z],
                        );
                        return Some(h);
                    }
                }
            } else if let Some(hit) = block_hit.filter(|_| !canceled && hit.is_none()) {
                let pos = [hit.block.x, hit.block.y, hit.block.z];
                let face = hit.direction.normal();
                host.handle_fishing_block_impact(&h, pos, hit.location, face);
                host.projectile_landed_event(
                    h.id,
                    Some(Who::Player),
                    [hit.location.x, hit.location.y, hit.location.z],
                );
                h.velocity = rebound(h.velocity, hit.location, h.position);
            } else if border.is_some() && hit.is_none() {
                h.border_bounce();
            }
        }
        State::Hooked(id) => {
            let hooked = host
                .mobs()
                .iter()
                .find(|m| m.id == id && m.alive())
                .map(|m| (m.position, f64::from(m.height())))
                .or_else(|| {
                    host.hook_targets().iter().find(|t| t.id == id).map(|t| {
                        let (lo, hi) = (t.bounds.min_position(), t.bounds.max_position());
                        (
                            Vec3::new((lo.x + hi.x) / 2.0, lo.y, (lo.z + hi.z) / 2.0),
                            hi.y - lo.y,
                        )
                    })
                })
                .or_else(|| {
                    host.armor_stands().iter().find(|a| a.id == id).map(|a| {
                        let b = a.bounds();
                        (a.position, b.max_position().y - b.min_position().y)
                    })
                })
                .or_else(|| {
                    host.boats()
                        .iter()
                        .find(|b| b.id == id)
                        .map(|b| (b.position, crate::boats::HEIGHT))
                })
                .or_else(|| {
                    host.carts()
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| (c.position, crate::minecarts::HEIGHT))
                })
                .or_else(|| {
                    host.dropped()
                        .iter()
                        .find(|i| i.id == id)
                        .map(|i| (i.position, horizon_client::entities::ItemEntity::WIDTH))
                })
                .or_else(|| {
                    host.tnts()
                        .iter()
                        .find(|t| t.id != 0 && t.id == id)
                        .map(|t| (t.position, crate::tnt::PrimedTnt::SIZE))
                });
            match hooked {
                Some((at, height)) => h.position = Vec3::new(at.x, at.y + height * 0.8, at.z),
                None => h.state = State::Flying,
            }
            return Some(h);
        }
        State::Bobbing => {
            let v = h.velocity;
            let mut force = match &medium {
                Some(m) => h.position.y + v.y - lifting_surface(m, b[1]),
                None => h.position.y + v.y - f64::from(b[1]) - f64::from(liquid),
            };
            if force.abs() < 0.01 {
                force += force.signum() * 0.1;
            }
            let r = f64::from(h.random.next_float());
            h.velocity = Vec3::new(v.x * 0.9, v.y - force * r * 0.2, v.z * 0.9);
            if h.nibble <= 0 && h.time_until_hooked <= 0 {
                h.open_water = true;
            } else {
                h.open_water = h.open_water
                    && h.out_of_water < 10
                    && (medium.is_some() || calculate_open_water(host, b));
            }
            if in_water {
                h.out_of_water = (h.out_of_water - 1).max(0);
                if h.nibble > 0 {
                    let mut sync_random = synchronized_random(h.uuid, host.world().game_time);
                    let dip = -0.1
                        * f64::from(sync_random.next_float())
                        * f64::from(sync_random.next_float());
                    h.velocity.y += dip;
                }
                catching_fish(host, &mut h, b);
            } else {
                h.out_of_water = (h.out_of_water + 1).min(10);
            }
        }
    }
    if !in_water && !h.on_ground {
        h.velocity.y -= f64::from(0.03_f32);
    }
    let mut scene = SceneCollisions {
        world: host.world(),
        binding: host.collision_binding(),
        subject: None,
    };
    let mut gate = horizon_client::move_gate::armed(
        host.loop_context(),
        h.id,
        "minecraft:fishing_bobber",
        horizon_world::entity_move::MoverType::SelfMovement,
        h.velocity,
    );
    let wanted = gate.delta();
    if let Ok(moved) = horizon_client::move_gate::scene_resolve(
        &mut gate,
        &mut scene,
        bounds(h.position),
        wanted,
        0.0,
        h.on_ground,
    ) {
        let horizontal = (moved.x - wanted.x).abs() > 1.0e-7 || (moved.z - wanted.z).abs() > 1.0e-7;
        h.on_ground = wanted.y < 0.0 && moved.y > wanted.y;
        h.position = Vec3::new(
            h.position.x + moved.x,
            h.position.y + moved.y,
            h.position.z + moved.z,
        );
        if h.state == State::Flying && (h.on_ground || horizontal) {
            h.velocity = Vec3::ZERO;
        }
    }
    host.entity_powder_snow_particles(h.previous, h.position, h.bounds(), h.velocity, false);
    h.velocity = Vec3::new(
        h.velocity.x * 0.92,
        h.velocity.y * 0.92,
        h.velocity.z * 0.92,
    );
    Some(h)
}

/// `FishingRodCast`: the stack in the arm holding the rod
/// (`FishingHookRenderer.getHoldingArm`) while the hook is out.
pub fn cast_rod<H: FishingHost + ?Sized>(h: &H) -> Option<&ItemStack> {
    h.hook_slot().as_ref()?;
    if main_hand_rod(h) {
        h.held()
    } else {
        h.offhand()
    }
}

pub fn main_hand_rod<H: FishingHost + ?Sized>(h: &H) -> bool {
    h.held().is_some_and(|s| can_cast_rod(h, s))
}

/// The hooks drawn here, with their owners' ids (0 for this player's own).
pub fn hooks_status<H: FishingHost + ?Sized>(h: &H) -> Vec<serde_json::Value> {
    let at = |p: Vec3| [p.x, p.y, p.z];
    let own = h.hook_slot().iter().map(|hook| (hook.id, 0, hook.position));
    let others = h
        .remote_hooks()
        .iter()
        .map(|hook| (hook.id, hook.owner, hook.position));
    own.chain(others)
        .map(|(id, owner, p)| {
            serde_json::json!({"id": id, "kind": "minecraft:fishing_bobber", "owner": owner, "position": at(p)})
        })
        .collect()
}

/// The local player's fishing hook: its position, whether a fish is biting,
/// and whether its block is in open water right now.
pub fn local_fishing_hook<H: FishingHost + ?Sized>(h: &H) -> Option<(Vec3, bool, bool)> {
    let hook = h.hook_slot().as_ref()?;
    let block = [
        hook.position.x.floor() as i32,
        hook.position.y.floor() as i32,
        hook.position.z.floor() as i32,
    ];
    Some((
        hook.position,
        hook.nibble > 0,
        calculate_open_water(h, block),
    ))
}

/// The hook for `horizon-ctl status`.
pub fn hook_status<H: FishingHost + ?Sized>(h: &H) -> Option<serde_json::Value> {
    let hook = h.hook_slot().as_ref()?;
    Some(serde_json::json!({
        "state": format!("{:?}", hook.state),
        "nibble": hook.nibble,
        "lured_in": hook.time_until_lured,
        "hooked_in": hook.time_until_hooked,
        "open_water": hook.open_water,
        "loot_table": hook.medium.as_ref().and_then(|m| m.loot_table.clone()),
    }))
}
