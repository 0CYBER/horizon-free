//! Remote / client-predicted hook stepping, LAN tracking, NPC hooks, and
//! vanilla differential reference runners.

use super::server::{catching_fish, use_fishing_rod, water_height};
use super::{
    FishingHost, HOOK_PULL_EVENT, Hook, NpcHook, State, bite_impulse, bounds, hook_in,
    lifting_surface, pull_hooked, push_remote_hook, rebound, remove_remote_hook_from,
    synchronized_random,
};
use horizon_client::chunk::Chunk;
use horizon_client::collisions::SceneCollisions;
use horizon_client::items::ItemStack;
use horizon_client::lan::entity::States;
use horizon_core::{
    geometry::{BlockHit, Vec3, traverse_blocks},
    position::BlockPos,
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use horizon_protocol::entity_data::Value;
use std::sync::Arc;

/// One tick of an NPC bobber: the movement of `FishingHook.tick` without the fishing.
pub fn step_npc_hook<H: FishingHost + ?Sized>(h: &mut H, hook: &mut NpcHook, owner: Vec3) {
    (hook.position, hook.velocity, hook.state, hook.on_ground) = client_hook_step(
        h,
        hook.id,
        Some(owner),
        (hook.position, hook.velocity, hook.state, hook.on_ground),
        &mut hook.random,
    );
}

/// Fishing hooks are never saved. Unloading the chunk clears the
/// owner's line even if the owner is playing in a different level.
pub fn unload_fishing_hooks<H: FishingHost + ?Sized>(h: &mut H, chunks: &[Arc<Chunk>]) {
    if chunks.is_empty() {
        return;
    }
    let dim = h.dim();
    let should_discard = hook_in(h.hook_slot(), dim).is_some_and(|hook| {
        let x = hook.position.x.floor() as i32 >> 4;
        let z = hook.position.z.floor() as i32 >> 4;
        chunks.iter().any(|c| c.x == x && c.z == z)
    });
    if should_discard {
        h.hook_slot_mut().discard();
    }
    h.discard_guest_hooks_in_chunks(chunks);
}

/// The hooks guests track: each player's in the level.
pub fn lan_hook_states<H: FishingHost + ?Sized>(h: &H, out: &mut States) {
    let dim = h.dim();
    h.track_guest_hooks(dim, out);
    let level = dim.id();
    for hook in h.npc_hooks().iter().filter(|hook| hook.dim() == level) {
        hook.track(out);
    }
}

/// `handleAddEntity` for a fishing bobber: this player's own becomes its
/// hook (`Player.fishing`), another player's is drawn on its line to them.
pub fn spawn_remote_hook<H: FishingHost + ?Sized>(
    h: &mut H,
    id: u32,
    uuid: [i32; 4],
    at: Vec3,
    velocity: Vec3,
    owner: i32,
) {
    if h.remote_entity_id() == Some(owner) {
        let mut hook = Hook::remote(id, at, uuid);
        hook.velocity = velocity;
        h.install_fishing_hook(hook);
    } else {
        push_remote_hook(h.remote_hooks_mut(), id, owner as u32, at, velocity, uuid);
    }
}

/// `FishingHook.onSyncedDataUpdated`: this player's hook is biting
/// (DATA_BITING), which `status` shows as a nibble.
pub fn remote_hook_data<H: FishingHost + ?Sized>(h: &mut H, id: u32, values: &[(u8, i32, Value)]) {
    let time = h.world().game_time;
    let is_remote = h.is_remote();
    let hooked = |value: &Value| match value {
        Value::Int(v) if *v > 0 => State::Hooked(*v as u32 - 1),
        _ => State::Flying,
    };
    if let Some(hook) = h
        .hook_slot_mut()
        .as_mut()
        .filter(|hook| hook.id == id && is_remote)
    {
        for (index, _, value) in values {
            match (index, value) {
                (9, Value::Bool(biting)) => {
                    hook.nibble = i32::from(*biting);
                    if *biting {
                        hook.velocity.y = bite_impulse(&mut synchronized_random(hook.uuid, time));
                    }
                }
                (8, value) => hook.state = hooked(value),
                _ => {}
            }
        }
    } else if let Some(hook) = h.remote_hooks_mut().iter_mut().find(|hook| hook.id == id) {
        for (index, _, value) in values {
            match (index, value) {
                (9, Value::Bool(biting)) => {
                    if *biting {
                        hook.velocity.y = bite_impulse(&mut synchronized_random(hook.uuid, time));
                    }
                }
                (8, value) => hook.state = hooked(value),
                _ => {}
            }
        }
    }
}

/// `FishingHook.handleEntityEvent(31)`: the server reeled in another
/// player's hook (`FishingHook.retrieve`), and `pullEntity` moves what it
/// hooked where that entity is simulated.
pub fn remote_hook_event<H: FishingHost + ?Sized>(h: &mut H, id: i32, event: i8) {
    if event != HOOK_PULL_EVENT {
        return;
    }
    let Some(own) = h.remote_entity_id().map(|e| e as u32) else {
        return;
    };
    let Some((hook_owner, hook_pos, hooked)) = h
        .remote_hooks()
        .iter()
        .find(|hook| hook.id == id as u32)
        .and_then(|hook| match hook.state {
            State::Hooked(hooked) => Some((hook.owner, hook.position, hooked)),
            _ => None,
        })
    else {
        return;
    };
    let Some(owner) = h
        .mobs()
        .iter()
        .find(|m| m.id == hook_owner)
        .map(|m| m.position)
    else {
        return;
    };
    let pulled = |v: Vec3| pull_hooked(v, hook_pos, owner);
    if hooked == own {
        if let Some(p) = h.player_mut() {
            p.velocity = pulled(p.velocity);
        }
    } else if h.controls_boat(hooked)
        && let Some(i) = h.boats().iter().position(|b| b.id == hooked)
    {
        h.update_boat(i, |b| b.velocity = pulled(b.velocity));
    } else if h.driven_mount_id() == Some(hooked)
        && let Some(m) = h.mob_mut_by_id(hooked)
    {
        m.velocity = pulled(m.velocity);
    }
}

/// `Entity.lerpMotion` for a hook a server tracks: the motion its own tick
/// moves it on with between the tracker's updates.
pub fn remote_hook_motion<H: FishingHost + ?Sized>(h: &mut H, id: u32, v: Vec3) -> bool {
    if !h.is_remote() {
        return false;
    }
    if let Some(hook) = h.hook_slot_mut().as_mut().filter(|hook| hook.id == id) {
        hook.velocity = v;
    } else if let Some(hook) = h.remote_hooks_mut().iter_mut().find(|hook| hook.id == id) {
        hook.velocity = v;
    } else {
        return false;
    }
    true
}

/// `FishingHook.tick` on a client: the interpolation step towards the
/// server's last update, then its own movement between the tracker's
/// updates (every five ticks), floating in water and riding what it
/// hooked, as the server's does.
pub fn tick_remote_hooks<H: FishingHost + ?Sized>(host: &mut H) {
    if !host.is_remote() {
        return;
    }
    if let Some(mut h) = host.hook_slot_mut().extract() {
        h.previous = h.position;
        h.position = h.lerp.step(h.position);
        let before = h.position;
        let owner = host.player().map(|p| p.position);
        (h.position, h.velocity, h.state, h.on_ground) = client_hook_step(
            host,
            h.id,
            owner,
            (h.position, h.velocity, h.state, h.on_ground),
            &mut h.random,
        );
        h.lerp.moved(h.position.subtract(before));
        host.hook_slot_mut().put_back(h);
    }
    let mut hooks = host.take_remote_hooks();
    for h in &mut hooks {
        h.previous = h.position;
        h.position = h.lerp.step(h.position);
        let before = h.position;
        let owner = host
            .mobs()
            .iter()
            .find(|m| m.id == h.owner)
            .map(|m| m.position);
        (h.position, h.velocity, h.state, h.on_ground) = client_hook_step(
            host,
            h.id,
            owner,
            (h.position, h.velocity, h.state, h.on_ground),
            &mut h.random,
        );
        h.lerp.moved(h.position.subtract(before));
    }
    host.set_remote_hooks(hooks);
}

/// `FishingHook.checkCollision` clips blocks on both sides of the connection.
pub fn hook_block_hit<H: FishingHost + ?Sized>(h: &H, from: Vec3, to: Vec3) -> Option<BlockHit> {
    let mut scene = SceneCollisions {
        world: h.world(),
        binding: h.collision_binding(),
        subject: None,
    };
    traverse_blocks(from, to, 1024, |p: BlockPos| {
        let state = h.world().block(p.x, p.y, p.z);
        if h.facts().is_air(state) {
            return None;
        }
        h.collision_binding()
            .collision_shape(&mut scene, state, [p.x, p.y, p.z])
            .ok()?
            .clip(from, to, p)
    })
    .ok()
    .flatten()
}

/// The stop on this level's world border of a hook's clip from `from`
/// that ended at `end` (`CollisionGetter.clipIncludingBorder`).
pub fn hook_border_stop<H: FishingHost + ?Sized>(
    h: &H,
    from: Vec3,
    end: Vec3,
) -> Option<horizon_client::projectiles::BorderStop> {
    horizon_client::projectiles::border_stop(from, end, h.border_bounds())
}

/// `FishingHook.tick`: one tick of movement without the fishing (the
/// server's): position, motion, state and whether it rests on the ground.
pub fn client_hook_step<H: FishingHost + ?Sized>(
    h: &mut H,
    id: u32,
    owner: Option<Vec3>,
    (mut position, mut velocity, state, mut on_ground): (Vec3, Vec3, State, bool),
    random: &mut EntityRandom,
) -> (Vec3, Vec3, State, bool) {
    let b = [
        position.x.floor() as i32,
        position.y.floor() as i32,
        position.z.floor() as i32,
    ];
    let liquid = water_height(h, b[0], b[1], b[2]).map_or(0.0, |w| w.0);
    let medium = if liquid > 0.0 || matches!(state, State::Hooked(_)) {
        None
    } else {
        h.hook_medium(id, position, owner)
    };
    let in_water = liquid > 0.0 || medium.is_some();
    match state {
        State::Flying if in_water => {
            velocity = Vec3::new(velocity.x * 0.3, velocity.y * 0.2, velocity.z * 0.3);
            return (position, velocity, State::Bobbing, on_ground);
        }
        State::Flying if velocity == Vec3::ZERO && on_ground => {
            return (position, velocity, state, on_ground);
        }
        State::Flying => {
            let to = position.add_vector(velocity);
            let hit = hook_block_hit(h, position, to);
            let end = hit.map_or(to, |hit| hit.location);
            if let Some(hit) = hit.filter(|_| hook_border_stop(h, position, end).is_none()) {
                velocity = rebound(velocity, hit.location, position);
            }
        }
        State::Hooked(id) => {
            let hooked = if h.remote_entity_id().is_some_and(|r| r as u32 == id) {
                h.player()
                    .map(|p| (p.position, f64::from(p.dimensions.height)))
            } else {
                h.mobs()
                    .iter()
                    .find(|m| m.id == id && m.alive())
                    .map(|m| (m.position, f64::from(m.height())))
                    .or_else(|| {
                        h.carts()
                            .iter()
                            .find(|c| c.id == id)
                            .map(|c| (c.position, crate::minecarts::HEIGHT))
                    })
                    .or_else(|| {
                        h.dropped()
                            .iter()
                            .find(|i| i.id == id)
                            .map(|i| (i.position, horizon_client::entities::ItemEntity::WIDTH))
                    })
            };
            return match hooked {
                Some((at, height)) => (
                    Vec3::new(at.x, at.y + height * 0.8, at.z),
                    Vec3::ZERO,
                    state,
                    on_ground,
                ),
                None => (position, velocity, State::Flying, on_ground),
            };
        }
        State::Bobbing => {
            let mut force = match &medium {
                Some(m) => position.y + velocity.y - lifting_surface(m, b[1]),
                None => position.y + velocity.y - f64::from(b[1]) - f64::from(liquid),
            };
            if force.abs() < 0.01 {
                force += force.signum() * 0.1;
            }
            let r = f64::from(random.next_float());
            velocity = Vec3::new(
                velocity.x * 0.9,
                velocity.y - force * r * 0.2,
                velocity.z * 0.9,
            );
        }
    }
    if !in_water && !on_ground {
        velocity.y -= f64::from(0.03_f32);
    }
    let mut scene = SceneCollisions {
        world: h.world(),
        binding: h.collision_binding(),
        subject: None,
    };
    let mut gate = horizon_client::move_gate::armed(
        h.loop_context(),
        id,
        "minecraft:fishing_bobber",
        horizon_world::entity_move::MoverType::SelfMovement,
        velocity,
    );
    let wanted = gate.delta();
    if let Ok(moved) = horizon_client::move_gate::scene_resolve(
        &mut gate,
        &mut scene,
        bounds(position),
        wanted,
        0.0,
        on_ground,
    ) {
        let horizontal = (moved.x - wanted.x).abs() > 1.0e-7 || (moved.z - wanted.z).abs() > 1.0e-7;
        on_ground = wanted.y < 0.0 && moved.y > wanted.y;
        position = Vec3::new(
            position.x + moved.x,
            position.y + moved.y,
            position.z + moved.z,
        );
        if state == State::Flying && (on_ground || horizontal) {
            velocity = Vec3::ZERO;
        }
    }
    velocity = Vec3::new(velocity.x * 0.92, velocity.y * 0.92, velocity.z * 0.92);
    (position, velocity, state, on_ground)
}

pub fn remove_remote_hook<H: FishingHost + ?Sized>(h: &mut H, id: u32) {
    if h.is_remote() && h.hook_slot().as_ref().is_some_and(|hook| hook.id == id) {
        h.hook_slot_mut().discard();
    }
    remove_remote_hook_from(h.remote_hooks_mut(), id);
}

pub fn clear_remote_hooks<H: FishingHost + ?Sized>(h: &mut H) {
    if h.is_remote() {
        h.hook_slot_mut().discard();
    }
    h.remote_hooks_mut().clear();
}

/// Run real `catchingFish` states for the vanilla differential harness.
pub fn fishing_tick_reference<H: FishingHost + ?Sized>(h: &mut H) -> Vec<serde_json::Value> {
    h.world_mut().weather.raining = false;
    let mut rows = Vec::new();
    for seed in [0_i64, 1, 42, 123456789, -1] {
        for phase in 0..5 {
            let mut hook = Hook::remote(1, Vec3::new(0.5, 400.0, 0.5), [0, 0, 0, 1]);
            hook.random.set_seed(seed);
            hook.nibble = if phase == 4 { 2 } else { 0 };
            hook.time_until_lured = if phase == 1 { 2 } else { 0 };
            hook.time_until_hooked = match phase {
                2 => 3,
                3 => 1,
                _ => 0,
            };
            hook.fish_angle = 12.5;
            catching_fish(h, &mut hook, [0, 400, 0]);
            rows.push(serde_json::json!({
                "seed": seed, "phase": phase, "nibble": hook.nibble,
                "lured": hook.time_until_lured, "hooked": hook.time_until_hooked,
                "angle_bits": hook.fish_angle.to_bits() as i32, "next": hook.random.next_long(),
            }));
        }
    }
    rows
}

/// Exercise the actual rod-use path with a table without a named sequence.
pub fn fishing_fallback_reference<H: FishingHost + ?Sized>(h: &mut H) -> Vec<serde_json::Value> {
    let rod = ItemStack::new("minecraft:fishing_rod", 1);
    let mut rows = Vec::new();
    for seed in [0_i64, 1, 42, 123456789, -1] {
        let position = h.player().expect("harness player").position;
        let Some(id) = h.next_entity_checked_inc() else {
            break;
        };
        let mut hook = Hook::remote(id, position, [0, 0, 0, 1]);
        hook.nibble = 10;
        hook.random.set_seed(seed);
        h.install_fishing_hook(hook);
        let item_start = h.dropped().len();
        let orb_start = h.orbs_len();
        h.world_mut().random.set_seed(seed);
        use_fishing_rod(h, &rod);
        let items: Vec<_> = h
            .dropped()
            .iter()
            .skip(item_start)
            .map(|item| item.stack.item.to_string())
            .collect();
        let xp = h.orb_values_from(orb_start);
        rows.push(serde_json::json!({
            "seed": seed, "level_next": h.world_mut().random.next_long(), "items": items, "xp": xp,
        }));
    }
    rows
}

/// Exercise server `FishingHook.tick` in still water and client prediction on stone.
/// Each sampled hook is retired between seeds; only the player's original hook is restored.
pub fn fishing_bobbing_reference<H: FishingHost + ?Sized>(h: &mut H) -> Vec<serde_json::Value> {
    let old_position = h.player().unwrap().position;
    let block = [
        old_position.x.floor() as i32,
        300,
        old_position.z.floor() as i32,
    ];
    let old_block = h.world().block(block[0], block[1], block[2]);
    let water = h.block_registry().default_state("minecraft:water").unwrap();
    h.level_set_block(block, water);
    assert_eq!(
        h.world().block(block[0], block[1], block[2]),
        water,
        "bobbing fixture water not placed"
    );
    let x = f64::from(block[0]) + 0.5;
    let z = f64::from(block[2]) + 0.5;
    h.player_mut().unwrap().position = Vec3::new(x, 300.0, z - 2.0);
    let old_offhand = h.offhand_replace(Some(ItemStack::new("minecraft:fishing_rod", 1)));
    let old_hook = h.hook_slot_mut().extract();
    h.world_mut().weather.raining = false;
    let mut rows = Vec::new();
    for seed in [0_i64, 1, 42, 123456789, -1] {
        let Some(id) = h.next_entity_checked_inc() else {
            break;
        };
        let mut hook = Hook::remote(id, Vec3::new(x, 300.5, z), [0, 0, 0, 1]);
        hook.state = State::Bobbing;
        hook.velocity = Vec3::new(0.1, 0.03, -0.2);
        hook.nibble = 0;
        hook.random.set_seed(seed);
        h.install_fishing_hook(hook);
        h.tick_fishing_now();
        let hook = h.hook_slot_mut().as_mut().expect("bobbing hook removed");
        rows.push(serde_json::json!({
            "seed": seed,
            "vx": hook.velocity.x.to_bits() as i64, "vy": hook.velocity.y.to_bits() as i64,
            "vz": hook.velocity.z.to_bits() as i64, "nibble": hook.nibble, "next": hook.random.next_long(),
        }));
        h.hook_slot_mut().discard();
    }
    let stone = h.block_registry().default_state("minecraft:stone").unwrap();
    h.level_set_block(block, stone);
    for (case, motion) in [
        Vec3::new(0.2, -0.4, 0.1),
        Vec3::new(-0.2, -0.4, 0.1),
        Vec3::new(0.0, -0.6, -0.2),
    ]
    .into_iter()
    .enumerate()
    {
        let mut state = (Vec3::new(x, 301.1, z), motion, State::Flying, false);
        let mut random = EntityRandom::own(LegacyRandom::new(0));
        for tick in 0..5 {
            state = client_hook_step(h, 1, None, state, &mut random);
            rows.push(serde_json::json!({
                "case": case, "tick": tick,
                "position": [state.0.x - f64::from(block[0]), state.0.y, state.0.z - f64::from(block[2])],
                "motion": [state.1.x, state.1.y, state.1.z],
            }));
        }
    }
    if let Some(hook) = old_hook {
        h.hook_slot_mut().put_back(hook);
    }
    h.offhand_replace(old_offhand);
    h.player_mut().unwrap().position = old_position;
    h.level_set_block(block, old_block);
    rows
}
