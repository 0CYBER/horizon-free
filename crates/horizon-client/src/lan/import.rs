//! `player-import`: a player's record, as `player-export` made it on another
//! server (or the same one), applied to the held player that has just logged in.
//!
//! The record can be applied whole or in parts. A part left out keeps what the
//! held player has: the state this server loaded for it when it logged in (its own
//! file, or a new player's defaults). The parts are named as the operator of a proxy
//! names them, and each is a set of the guest's fields:
//!
//! | part | what it sets |
//! | --- | --- |
//! | `inventory` | the inventory, armour, off hand and the selected slot |
//! | `ender_chest` | the ender chest |
//! | `experience` | the level, the progress, the total and the seed |
//! | `health` | health and absorption, food, saturation, exhaustion and its timer, and the body's air, fire and freezing |
//! | `effects` | the active effects |
//! | `game_mode` | the game mode, the flight and its speed |
//! | `position` | where it stands, how it looks, whether it is on the ground, its fall and motion, the vehicle it rode |
//! | `spawn_point` | the respawn point |
//! | `recipe_book` | the recipe book |
//! | `advancements` | the advancements and the statistics (the caller applies them: they need the game's tree and counters) |
//!
//! What the record holds that no part names (the compound's keys Horizon does not
//! model) is taken when every part is.
use super::{
    guest::{Guest, SavedBody},
    hub::Hub,
    playerdata,
};
use crate::save::Level;
use horizon_core::nbt::{Limits, Tag, read_named};
use horizon_world::attributes::{Definition, entity::Catalog};
use serde_json::Value;

/// The parts of a record, in the order the replies list them.
pub const PARTS: [&str; 10] = [
    "inventory",
    "ender_chest",
    "experience",
    "health",
    "effects",
    "game_mode",
    "position",
    "spawn_point",
    "recipe_book",
    "advancements",
];

/// What an import did, for the caller to finish.
#[derive(Debug, PartialEq)]
pub struct Imported {
    /// The parts that were applied, in [`PARTS`] order.
    pub parts: Vec<&'static str>,
    /// The advancements and the statistics to give the player, when the advancements part was
    /// asked for: they need the game's tree and its counters.
    pub advancements: Option<Value>,
    pub stats: Option<Value>,
    /// Whether the other players are told the player has arrived (when it is placed).
    pub announce: bool,
    /// Whether the request asks the player to be let into the world now. The import never places
    /// it itself: the game writes the player's file first and places it then, as for
    /// `player-confirm`. Until then it stays held, and `player-drop` removes it.
    pub place: bool,
    /// The record's hand-over.
    pub handover: u128,
    /// Whether the import moved the player to another chunk than the one its view was built
    /// around. The chunk centre was sent at once, but the chunks around the new place come with
    /// the next ticks: whoever reads the player's world must wait for them.
    pub recentered: bool,
}

/// What a request of `player-import` asks: the record, the parts (all by default)
/// and whether the world is told (yes by default).
struct Request<'a> {
    record: &'a Value,
    parts: Vec<&'static str>,
    announce: bool,
    place: bool,
    arrival: Arrival,
}

/// Where the player stands when it arrives, when the request says so instead of the record:
/// what a proxy knows of its client, which the frozen source may not have seen yet.
#[derive(Default, Debug, PartialEq)]
struct Arrival {
    position: Option<[f64; 3]>,
    /// Yaw and pitch, in degrees.
    rotation: Option<[f32; 2]>,
    on_ground: Option<bool>,
    /// Blocks a tick, as the body keeps it.
    velocity: Option<[f64; 3]>,
}

impl Arrival {
    fn is_empty(&self) -> bool {
        *self == Arrival::default()
    }
}

/// A position the server will put a player at: finite and inside the world's limit. Nothing
/// is asked of the border, the blocks or the chunks, as a vanilla server asks nothing of the
/// place a player's file names.
/// The same bounds as the record's own position ([`check_values`]).
fn check_position(p: [f64; 3]) -> Result<[f64; 3], String> {
    if p.iter().all(|c| c.is_finite())
        && p[0].abs() <= MAX_XZ
        && p[2].abs() <= MAX_XZ
        && p[1].abs() <= MAX_Y
    {
        Ok(p)
    } else {
        Err(format!(
            "{p:?} is not a position: x and z must be numbers within {MAX_XZ}, y within {MAX_Y}"
        ))
    }
}

/// For the tests of the hub: whether a position is one the server will take.
#[cfg(test)]
pub fn check_position_for_tests(p: [f64; 3]) -> bool {
    check_position(p).is_ok()
}

/// `N` numbers out of a JSON list.
fn numbers<const N: usize>(value: &Value, what: &str) -> Result<[f64; N], String> {
    let list = value
        .as_array()
        .filter(|l| l.len() == N)
        .ok_or_else(|| format!("{what} is a list of {N} numbers"))?;
    let mut out = [0.0; N];
    for (slot, v) in out.iter_mut().zip(list) {
        *slot = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("{what} holds only finite numbers"))?;
    }
    Ok(out)
}

fn read_arrival(request: &Value) -> Result<Arrival, String> {
    let given = |key: &str| request.get(key).filter(|v| !v.is_null());
    let position = match given("position") {
        Some(v) => Some(check_position(numbers::<3>(v, "position")?)?),
        None => None,
    };
    let rotation = match given("rotation") {
        Some(v) => {
            let [yaw, pitch] = numbers::<2>(v, "rotation")?;
            // Entity.setXRot: the pitch is taken modulo a turn (`frem`, the sign of the
            // dividend, as Rust's `%`), then cut to a quarter turn each way; setYRot keeps the
            // yaw as it is.
            let (yaw, pitch) = (yaw as f32, pitch as f32);
            // Finite as an f64 is not enough: past f32::MAX the cast gives an infinity (and
            // the pitch's modulo a NaN), which Entity.load would refuse.
            if !yaw.is_finite() || !pitch.is_finite() {
                return Err("rotation holds only numbers a float can hold".into());
            }
            let pitch = (pitch % 360.0).clamp(-90.0, 90.0);
            Some([yaw, pitch])
        }
        None => None,
    };
    // Entity.load: a component over 10 blocks a tick reads as 0.
    let velocity = match given("velocity") {
        Some(v) => Some(numbers::<3>(v, "velocity")?.map(|c| if c.abs() > 10.0 { 0.0 } else { c })),
        None => None,
    };
    let on_ground = match given("on_ground") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("on_ground is true or false".into()),
    };
    Ok(Arrival {
        position,
        rotation,
        on_ground,
        velocity,
    })
}

fn read_request(request: &Value) -> Result<Request<'_>, String> {
    let record = request
        .get("record")
        .filter(|r| r.is_object())
        .ok_or("the request needs a record")?;
    let parts = match request.get("parts") {
        None | Some(Value::Null) => PARTS.to_vec(),
        Some(Value::Array(names)) => {
            let mut parts = Vec::new();
            for name in names {
                let name = name.as_str().ok_or("a part is a name")?;
                let part = PARTS
                    .iter()
                    .find(|p| **p == name)
                    .ok_or_else(|| format!("{name:?} is not a part of a record"))?;
                if !parts.contains(part) {
                    parts.push(*part);
                }
            }
            // Always in the order of PARTS, whatever order they were asked in.
            PARTS.into_iter().filter(|p| parts.contains(p)).collect()
        }
        Some(_) => return Err("parts is a list of names".into()),
    };
    let announce = match request.get("announce") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("announce is true or false".into()),
    };
    let place = match request.get("place") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("place is true or false".into()),
    };
    let arrival = read_arrival(request)?;
    if !arrival.is_empty() && !parts.contains(&"position") {
        return Err(
            "position, rotation, on_ground and velocity belong to the position part, which is not imported"
                .into(),
        );
    }
    Ok(Request {
        record,
        parts,
        announce,
        place,
        arrival,
    })
}

/// Reads the player compound and the hand-over id out of a record, after checking the record
/// is one this server can take for `uuid`.
fn read_compound(record: &Value, uuid: u128) -> Result<(Tag, u128), String> {
    match record.get("version").and_then(Value::as_i64) {
        Some(super::arrivals::RECORD_VERSION) => {}
        Some(other) => return Err(format!("record version {other} is not understood")),
        None => return Err("the record has no version".into()),
    }
    let theirs = record.get("data_version").and_then(Value::as_i64);
    if theirs != Some(i64::from(horizon_world::DATA_VERSION)) {
        return Err(format!(
            "the record is of data version {theirs:?}, this server's is {}",
            horizon_world::DATA_VERSION
        ));
    }
    let named = record.get("uuid").and_then(Value::as_str);
    if named.and_then(super::arrivals::parse_uuid) != Some(uuid) {
        return Err("the record is another player's".into());
    }
    let Some(handover) = record
        .get("handover")
        .and_then(Value::as_str)
        .and_then(super::arrivals::parse_handover)
    else {
        return Err("the record has no hand-over id: export it with freeze".into());
    };
    let text = record
        .get("player")
        .and_then(Value::as_str)
        .ok_or("the record has no player compound")?;
    let bytes = crate::skins::base64_decode(text).ok_or("the player compound is not base64")?;
    let (named, _) = read_named(&bytes, Limits::saved())
        .map_err(|e| format!("the player compound is not NBT: {e}"))?;
    match named.tag {
        tag @ Tag::Compound(_) => Ok((tag, handover)),
        _ => Err("the player compound is not a compound".into()),
    }
}

/// The farthest a position may be from the origin on x and z, and on y: what vanilla's
/// `Entity.load` clamps a saved position to (`Mth.clamp(x, -3.0000512E7, 3.0000512E7)`, y
/// to +-2.0E7).
const MAX_XZ: f64 = 3.000_051_2e7;
const MAX_Y: f64 = 2.0e7;

/// The record's saved `Pos` as written: three finite doubles inside the world's
/// limits. `read_player` clamps the position the way `Entity.load` does, so the
/// raw values decide whether the record is acceptable at all.
fn check_raw_position(tag: &Tag) -> Result<(), String> {
    let Some(raw) = tag.get("Pos") else {
        return Ok(());
    };
    // The same numeric decode `read_player` and vanilla's codec accept.
    let Some(p) = crate::save::read_doubles::<3>(Some(raw)) else {
        return Err("the record's position is not a number".into());
    };
    if !p.iter().all(|v| v.is_finite()) {
        return Err("the record's position is not a number".into());
    }
    if p[0].abs() > MAX_XZ || p[2].abs() > MAX_XZ || p[1].abs() > MAX_Y {
        return Err("the record's position is out of the world".into());
    }
    Ok(())
}

/// Refuses a compound whose values no player can have. `Entity.load` throws on a position or
/// rotation that is not finite; a record comes from another machine, so it is checked rather
/// than clamped, and a health of zero or less (a dead player) is refused too.
fn check_values(level: &Level, attributes: &Catalog) -> Result<(), String> {
    let finite = |what: &str, values: &[f64]| {
        if values.iter().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(format!("the record's {what} is not a number"))
        }
    };
    finite(
        "rotation",
        &[f64::from(level.rotation[0]), f64::from(level.rotation[1])],
    )?;
    finite("motion", &level.motion)?;
    finite(
        "health",
        &[
            f64::from(level.health),
            f64::from(level.absorption),
            f64::from(level.saturation),
            f64::from(level.xp_progress),
            level.fall_distance,
        ],
    )?;
    if level.health <= 0.0 {
        return Err("the record's player is dead".into());
    }
    // The bounds the attribute catalog keeps (vanilla's: `Attributes.MAX_HEALTH` at most 1024,
    // `MAX_ABSORPTION` 0 to 2048): health is at most `max_health`'s maximum and absorption inside
    // `max_absorption`'s bounds. The bounds vanilla's own data keeps (26.3's bytecode): an effect's
    // amplifier is 0 to 255 (`MobEffectInstance` clamps it), and food exhaustion is at most 40
    // (`FoodData.addExhaustion`). A stack's count needs nothing here: `item_from_nbt` takes one out of
    // `ItemStack`'s `intRange(1, 99)` as 1.
    let bounds = |name| attributes.definition(name).and_then(Definition::bounds);
    let health = f64::from(level.health);
    let absorption = f64::from(level.absorption);
    if bounds("minecraft:max_health").is_some_and(|(_, max)| health > max)
        || bounds("minecraft:max_absorption")
            .is_some_and(|(min, max)| !(min..=max).contains(&absorption))
    {
        return Err("the record's health is past what a player can have".into());
    }
    if !(0.0..=40.0).contains(&level.food_exhaustion) {
        return Err("the record's food exhaustion is past what a player can have".into());
    }
    if level.active_effects.iter().any(|e| {
        std::iter::successors(Some(e), |e| e.hidden.as_deref())
            .any(|e| !(0..=255).contains(&e.amplifier))
    }) {
        return Err("the record holds an effect no player can have".into());
    }
    Ok(())
}

struct GameMode {
    mode: i32,
    previous: Option<i32>,
    abilities: super::abilities::PlayerAbilities,
}

/// What the held player has now, for the parts that are not imported.
struct Kept {
    inventory: Option<(
        Vec<Option<crate::items::ItemStack>>,
        [Option<crate::items::ItemStack>; 4],
        Option<crate::items::ItemStack>,
        usize,
    )>,
    equipment: Option<horizon_items::equipment::Equipment>,
    ender: Option<Vec<Option<crate::items::ItemStack>>>,
    experience: Option<(i32, f32, i32, i32, i32)>,
    health: Option<(f32, Option<f32>, i32, f32, u32)>,
    effects: Option<crate::effects::PlayerEffects>,
    game_mode: Option<GameMode>,
    position: Option<([f64; 3], [f64; 3], f32, f32, f32, bool, Option<[i32; 4]>)>,
    spawn: Option<(Option<[f64; 3]>, Option<(String, [i32; 3], f32, f32, bool)>)>,
    recipes: Option<crate::recipe_book::Settings>,
    /// The body's values: its fall goes with the position, its air and fire with the
    /// health.
    body: Option<SavedBody>,
    other: Option<(
        Option<Tag>,
        super::waypoints::Icon,
        Option<(String, [i32; 3])>,
        bool,
        Vec<String>,
        horizon_mod_runtime::attachments::Attachments,
    )>,
    dimension: horizon_core::LevelName,
}

impl Kept {
    fn of(g: &Guest, parts: &[&str]) -> Self {
        let has = |p: &str| parts.contains(&p);
        let all = parts.len() == PARTS.len();
        Kept {
            inventory: (!has("inventory")).then(|| {
                (
                    g.inventory.clone(),
                    g.armor.clone(),
                    g.offhand.clone(),
                    g.selected,
                )
            }),
            equipment: (!has("inventory")).then(|| g.equipment.clone()),
            ender: (!has("ender_chest")).then(|| g.ender_items.clone()),
            experience: (!has("experience")).then_some((
                g.xp_level,
                g.xp_progress,
                g.xp_total,
                g.score,
                g.xp_seed,
            )),
            health: (!has("health")).then_some((
                g.health,
                g.saved_absorption,
                g.food,
                g.saturation,
                g.death_time,
            )),
            effects: (!has("effects")).then(|| g.effects.clone()),
            game_mode: (!has("game_mode")).then_some(GameMode {
                mode: g.game_mode,
                previous: g.previous_game_mode,
                abilities: g.abilities,
            }),
            position: (!has("position")).then_some((
                g.position,
                g.previous_position,
                g.yaw,
                g.pitch,
                g.head_yaw,
                g.on_ground,
                g.saved_vehicle,
            )),
            spawn: (!has("spawn_point")).then(|| (g.spawn, g.respawn_elsewhere.clone())),
            recipes: (!has("recipe_book")).then(|| g.recipe_book.clone()),
            body: g.loaded_body,
            other: (!all).then(|| {
                (
                    g.saved.clone(),
                    g.waypoint_icon.clone(),
                    g.last_death.clone(),
                    g.seen_credits,
                    g.post_effects.clone(),
                    horizon_mod_runtime::attachments::Attachments::clone(&g.attachments),
                )
            }),
            dimension: g.dimension,
        }
    }

    /// Puts back what the import must not have changed.
    fn restore(self, g: &mut Guest, parts: &[&str]) {
        let has = |p: &str| parts.contains(&p);
        if let Some((inventory, armor, offhand, selected)) = self.inventory {
            (g.inventory, g.armor, g.offhand, g.selected) = (inventory, armor, offhand, selected);
        }
        if let Some(equipment) = self.equipment {
            g.equipment = equipment;
        }
        if let Some(ender) = self.ender {
            g.ender_items = ender;
        }
        if let Some((level, progress, total, score, seed)) = self.experience {
            (g.xp_level, g.xp_progress, g.xp_total, g.score, g.xp_seed) =
                (level, progress, total, score, seed);
        }
        if let Some((health, absorption, food, saturation, death_time)) = self.health {
            (g.health, g.saved_absorption, g.food, g.saturation) =
                (health, absorption, food, saturation);
            g.death_time = death_time;
        }
        if let Some(effects) = self.effects {
            g.effects = effects;
        }
        if let Some(mode) = self.game_mode {
            g.game_mode = mode.mode;
            g.previous_game_mode = mode.previous;
            g.abilities = mode.abilities;
        }
        if let Some((position, previous, yaw, pitch, head, ground, vehicle)) = self.position {
            g.place(position); // loaded before `addEntity`: the tickets start there
            g.previous_position = previous;
            (g.yaw, g.pitch, g.head_yaw, g.on_ground) = (yaw, pitch, head, ground);
            // The vehicle the player rode goes with where it stands.
            g.saved_vehicle = vehicle;
        }
        if let Some((spawn, elsewhere)) = self.spawn {
            (g.spawn, g.respawn_elsewhere) = (spawn, elsewhere);
        }
        if let Some(recipes) = self.recipes {
            g.recipe_book = recipes;
        }
        // The body mixes the two: its fall and motion go with the position, its air, fire,
        // freezing, hurt time, food exhaustion and timer with the health. What a part does
        // not take is put back value by value.
        match (self.body, g.loaded_body.as_mut()) {
            (Some(mine), Some(imported)) => {
                if !has("position") {
                    imported.fall_distance = mine.fall_distance;
                    imported.velocity = mine.velocity;
                    imported.impulse = mine.impulse;
                    imported.spawn_extra_particles_on_fall = mine.spawn_extra_particles_on_fall;
                }
                if !has("health") {
                    imported.fire_ticks = mine.fire_ticks;
                    imported.air = mine.air;
                    imported.ticks_frozen = mine.ticks_frozen;
                    imported.food_exhaustion = mine.food_exhaustion;
                    imported.food_tick_timer = mine.food_tick_timer;
                    imported.hurt_time = mine.hurt_time;
                }
            }
            (Some(mine), None) => g.loaded_body = Some(mine),
            (None, Some(imported)) if !has("health") => imported.hurt_time = 0,
            (None, _) => {}
        }
        if let Some((saved, icon, death, credits, post, attachments)) = self.other {
            g.waypoint_icon = icon;
            (g.saved, g.last_death, g.seen_credits, g.post_effects) = (saved, death, credits, post);
            g.attachments.replace_contents(attachments);
        }
        // The client is in one dimension, and only a login can change it.
        g.dimension = self.dimension;
    }
}

/// Applies the request to the held player `uuid` and tells its client, leaving it held
/// (`Hub::confirm_arrival` places it). The caller gives the player its advancements and
/// statistics (`Imported::advancements`, `Imported::stats`).
///
/// Nothing changes when it refuses: the record is read and checked first, and the
/// guest is touched only once everything is known to be well. It refuses everything once
/// the server has begun to stop.
/// `attributes`: the game's attribute catalog, whose bounds the record's values are checked
/// against. `prototypes`: the game's item prototypes, which the record's stacks are
/// built against (`playerdata::apply`).
pub fn import_player(
    hub: &mut Hub,
    attributes: &Catalog,
    prototypes: &crate::item_data::ItemPrototypes,
    uuid: u128,
    request: &Value,
) -> Result<Imported, String> {
    if hub.transfers.as_ref().is_some_and(|t| t.stopping) {
        return Err(super::arrivals::STOPPING.into());
    }
    let request = read_request(request)?;
    let (tag, handover) = read_compound(request.record, uuid)?;
    let Some(i) = hub
        .guests
        .iter()
        .position(|g| g.uuid == uuid && g.held && !g.placed)
    else {
        return Err("no player with that unique id is held".into());
    };
    if !hub.guests[i].left_reason.is_empty() {
        return Err("that player is leaving".into());
    }
    if hub.guests[i]
        .arrival_handover
        .is_some_and(|theirs| theirs != handover)
    {
        return Err("that player's record of another hand-over was imported".into());
    }
    check_raw_position(&tag)?;
    let mut level = Level::default();
    level.read_player(&tag);
    check_values(&level, attributes)?;
    // A record with a vehicle still to restore (`RootVehicle`) puts the player back on it, at
    // the vehicle's own saved place: a position named by the request would be undone as soon
    // as the vehicle is restored, so the two cannot be taken together.
    if request.arrival.position.is_some()
        && (level.root_vehicle.is_some() || tag.get("RootVehicle").is_some())
    {
        return Err(
            "the record has a vehicle to restore (RootVehicle): a position cannot be named with it"
                .into(),
        );
    }
    // What `playerdata::load` gives `apply` too: the whole compound, for the keys Horizon
    // does not model, the mods' attachments and the body's values.
    level.player_extra = Some(tag);
    // A position in another dimension than the client's cannot be taken: the client
    // would have to change its world, and only a login does that.
    if request.parts.contains(&"position") {
        let theirs = playerdata_dimension(&level);
        if theirs != hub.guests[i].dimension {
            return Err(format!(
                "the record is in {theirs}, the held player in {}: the position cannot be taken",
                hub.guests[i].dimension
            ));
        }
    }
    // Without a position the record's dimension is discarded (`Kept` puts the held one back
    // below), so it must not reach `apply`, which would intern its name for the process's life.
    if !request.parts.contains(&"position") {
        level.dimension.clear();
    }
    let kept = Kept::of(&hub.guests[i], &request.parts);
    // `apply` fills the slots a record holds and leaves the others as they are, which is right
    // for a player loaded into an empty guest and wrong here: the held player holds what its
    // own file gave it on this server, and an imported inventory REPLACES that, a slot the
    // record leaves empty being empty afterwards.
    hub.guests.update(i, |g| {
        if request.parts.contains(&"inventory") {
            g.inventory.iter_mut().for_each(|slot| *slot = None);
            g.armor = Default::default();
            g.offhand = None;
            g.equipment = Default::default();
        }
        if request.parts.contains(&"ender_chest") {
            g.ender_items.iter_mut().for_each(|slot| *slot = None);
        }
        playerdata::apply(g, &level, prototypes);
        kept.restore(g, &request.parts);
        // What the request says of where the player stands wins over the record.
        let a = &request.arrival;
        if let Some(p) = a.position {
            g.place(p);
        }
        if let Some([yaw, pitch]) = a.rotation {
            g.yaw = yaw;
            g.pitch = pitch;
            g.head_yaw = yaw;
        }
        if let Some(ground) = a.on_ground {
            g.on_ground = ground;
        }
        if let Some(velocity) = a.velocity
            && let Some(body) = g.loaded_body.as_mut()
        {
            body.velocity = velocity;
        }
    });
    // Everything the import changed reaches the client now, so that a proxy sees the
    // player as it will be; the player stays held until it is placed or dropped.
    let recentered = hub.send_arrival_state(i);
    let recentered = hub.guests.update(i, |g| {
        // A retry of this hand-over's import finds the view already moved: it still answers that
        // the chunks around the new place are on their way, as the first reply did.
        let recentered =
            recentered || (g.arrival_handover == Some(handover) && g.arrival_recentered);
        g.arrival_recentered = recentered;
        g.imported = true;
        g.arrival_announce = request.announce;
        g.arrival_handover = Some(handover);
        recentered
    });
    let records = |key: &str| {
        request
            .parts
            .contains(&"advancements")
            .then(|| request.record.get(key).cloned())
            .flatten()
            .filter(|a| !a.is_null())
    };
    Ok(Imported {
        advancements: records("advancements"),
        stats: records("stats"),
        parts: request.parts,
        announce: request.announce,
        place: request.place,
        handover,
        recentered,
    })
}

/// The dimension a record names, the way `playerdata::apply` places it: any level, with the
/// Overworld for a record that names none.
fn playerdata_dimension(level: &Level) -> String {
    match level.dimension.as_str() {
        "" => "minecraft:overworld".to_owned(),
        d => d.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The raw check reads `Pos` with the same numeric codec the load does,
    /// and refuses what no player can have.
    #[test]
    fn a_raw_position_accepts_numeric_tags_and_refuses_nan_and_the_far_world() {
        let doubles = |v: [f64; 3]| {
            Tag::compound([(
                "Pos",
                Tag::List(v.map(|v| Tag::Double(v.to_bits())).to_vec()),
            )])
        };
        assert!(check_raw_position(&doubles([8.5, 64.0, -2.5])).is_ok());
        assert!(
            check_raw_position(&Tag::compound([(
                "Pos",
                Tag::List(vec![
                    Tag::Int(8),
                    Tag::Float(64.0f32.to_bits()),
                    Tag::Long(-2),
                ]),
            )]))
            .is_ok()
        );
        assert!(check_raw_position(&doubles([f64::NAN, 64.0, 0.0])).is_err());
        assert!(check_raw_position(&doubles([40_000_000.0, 64.0, 0.0])).is_err());
        assert!(check_raw_position(&Tag::Compound(Default::default())).is_ok());
    }
}
