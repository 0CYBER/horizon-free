//! `/recipe`, `/damage`, `/rotate`, `/swing`, `/playsound`, `/stopsound`,
//! `/particle`, `/attribute`, `/ride`, `/spreadplayers` and `/serverpack`.
use super::{Arg, Context, Game, R, Target, err, wrap_degrees};
use crate::game::living_attributes::AttributeWrite;
use crate::game::minecarts::CartHit;
use crate::game::vehicle_teleport::TeleportMotion;
use horizon_client::{
    mobs::{Damage, DamageKind, MobEvent, NamedDamage, Who, finalize, spawn_rules},
    text::{self, Text},
};
use horizon_core::geometry::trig;
use horizon_core::nbt::Tag;
use horizon_core::random::RandomSource;
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::attribute_map::ValueKind;
use horizon_world::damage_source::Catalog as DamageCatalog;

#[path = "attribute_gear.rs"]
mod attribute_gear;

fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}
/// `UUID.nameUUIDFromBytes`: MD5, version 3, IETF variant.
fn name_uuid_from_bytes(bytes: &[u8]) -> u128 {
    let mut h = horizon_protocol::crypto::md5(bytes);
    h[6] = (h[6] & 0x0f) | 0x30;
    h[8] = (h[8] & 0x3f) | 0x80;
    u128::from_be_bytes(h)
}
/// `ChatFormatting`-free float text as `Component.translatable` prints a `double`.
fn java_double_text(v: f64) -> Text {
    Text::literal(horizon_core::java_number::double_to_string(v))
}
/// `SpawnArmorTrimsCommand.VANILLA_TRIM_PATTERNS`.
const VANILLA_TRIM_PATTERNS: [&str; 18] = [
    "minecraft:sentry",
    "minecraft:dune",
    "minecraft:coast",
    "minecraft:wild",
    "minecraft:ward",
    "minecraft:eye",
    "minecraft:vex",
    "minecraft:tide",
    "minecraft:snout",
    "minecraft:rib",
    "minecraft:spire",
    "minecraft:wayfinder",
    "minecraft:shaper",
    "minecraft:silence",
    "minecraft:raiser",
    "minecraft:host",
    "minecraft:flow",
    "minecraft:bolt",
];
/// `SpawnArmorTrimsCommand.VANILLA_TRIM_MATERIALS`.
const VANILLA_TRIM_MATERIALS: [&str; 11] = [
    "minecraft:quartz",
    "minecraft:iron",
    "minecraft:netherite",
    "minecraft:redstone",
    "minecraft:copper",
    "minecraft:gold",
    "minecraft:emerald",
    "minecraft:diamond",
    "minecraft:lapis",
    "minecraft:amethyst",
    "minecraft:resin",
];
/// `Util.createIndexLookup(order)`: a name's place in `order`, -1 outside it.
fn trim_order(order: &[&str], name: &str) -> i32 {
    order
        .iter()
        .position(|&n| n == name)
        .map_or(-1, |at| at as i32)
}
/// Every `.json` under `dir`, recursively: a trim id may be nested, as in
/// `example:armor/coast` under `trim_pattern/armor/`.
fn trim_json_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            trim_json_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "json") {
            out.push(path);
        }
    }
}

/// `ParticleArgument`'s refusal, for an options value the `/particle`
/// execution cannot decode: the codec's own message, never a silent success.
fn particle_invalid_options(
    registries: &horizon_client::command::args::Registries,
    ty: horizon_client::particles::ParticleType,
    opts: &Option<horizon_core::nbt::Compound>,
) -> horizon_client::command::CommandError {
    use horizon_client::particles::ParticleType;
    let tag = Tag::Compound(opts.clone().unwrap_or_default());
    let message = horizon_client::command::args::particle_options(&ty.id(), &tag, registries)
        .err()
        .unwrap_or_else(|| {
            let first = match ty {
                ParticleType::Block
                | ParticleType::BlockCrumble
                | ParticleType::BlockMarker
                | ParticleType::FallingDust
                | ParticleType::DustPillar => "block_state",
                ParticleType::Item => "item",
                ParticleType::Trail => "target",
                ParticleType::Vibration => "destination",
                ParticleType::Geyser
                | ParticleType::GeyserPlume
                | ParticleType::GeyserBase
                | ParticleType::GeyserPoof => "water_blocks",
                ParticleType::Dust
                | ParticleType::EntityEffect
                | ParticleType::TintedLeaves
                | ParticleType::Flash => "color",
                ParticleType::DustColorTransition => "from_color",
                ParticleType::SculkCharge => "roll",
                ParticleType::Shriek => "delay",
                ParticleType::CurrentDown => "radius",
                _ => "",
            };
            if first.is_empty() {
                "Not a number".to_owned()
            } else {
                format!(
                    "No key {first} in MapLike[{}]",
                    horizon_client::snbt::to_snbt(&tag)
                )
            }
        });
    err("particle.invalidOptions", &[&message])
}

/// Whether `ty`'s options codec requires its fields: without them there is
/// no particle to draw, so `/particle` reports the codec's refusal instead.
fn particle_needs_options(ty: horizon_client::particles::ParticleType) -> bool {
    use horizon_client::particles::ParticleType;
    matches!(
        ty,
        ParticleType::Trail
            | ParticleType::Vibration
            | ParticleType::Geyser
            | ParticleType::GeyserPlume
            | ParticleType::GeyserBase
            | ParticleType::GeyserPoof
            | ParticleType::Dust
            | ParticleType::DustColorTransition
            | ParticleType::EntityEffect
            | ParticleType::TintedLeaves
            | ParticleType::Flash
            | ParticleType::SculkCharge
            | ParticleType::Shriek
            | ParticleType::CurrentDown
    )
}

impl Game<'_> {
    // ---- /recipe -----------------------------------------------------------

    /// Learnable recipes and registered hidden crafting kinds for `/recipe` resolution.
    pub(super) fn learnable_recipes(&self) -> Vec<String> {
        let index = &self.stations().recipe_index;
        index
            .ids()
            .filter(|id| {
                !index.special(id)
                    || matches!(
                        self.recipes().recipe(id),
                        Some(horizon_client::crafting::Recipe::Mod(_))
                    )
            })
            .cloned()
            .collect()
    }
    pub(super) fn cmd_recipe(&mut self, id: &str, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::recipe::recipe(self, id, ctx)
    }

    /// ServerRecipeBook.addRecipes/removeRecipes for the player in place: how
    /// many recipe book displays changed (a transmute recipe has one per
    /// material count).
    pub(in crate::game) fn change_recipes(&mut self, give: bool, recipes: &[String]) -> i32 {
        let (recipes, custom_count) = self.change_mod_crafting_recipes(give, recipes);
        if give {
            return custom_count + self.award_recipes(&recipes) as i32;
        }
        let index = &world_stations!(self).recipe_index;
        let removed = self.level.recipe_book.remove_recipes(index, &recipes);
        let count = custom_count + removed.len() as i32;
        if count != 0 {
            self.invalidate_mod_book_placement_knowledge();
        }
        // A network player's client drops them from its book.
        if self.lan_acting.is_some() && !removed.is_empty() {
            self.guest_packets.push(C::RecipeBookRemove(
                horizon_protocol::packets::recipes::RecipeBookRemove { ids: removed },
            ));
        }
        count
    }

    // ---- /rotate and /swing -----------------------------------------------------------

    pub(super) fn cmd_rotate(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::rotate::rotate(self, ctx)
    }
    pub(super) fn cmd_swing(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::swing::swing(self, ctx)
    }

    /// `ServerPackCommand.pushPack`/`popPack`: the packet goes to every
    /// connection, with no feedback and a 0 result. A push without a uuid
    /// names the pack `UUID.nameUUIDFromBytes` of the url's bytes, and
    /// without a hash its hash is empty; `ClientboundResourcePackPushPacket`
    /// refuses a hash over 40 UTF-16 code units, so nothing is sent then —
    /// the failure is `command.failed` with that message as hover, as
    /// `Commands`' catch prints a thrown `IllegalArgumentException`.
    pub(super) fn cmd_serverpack(&mut self, id: &str, ctx: &Context) -> R<i32> {
        use horizon_protocol::packets::configuration::{ResourcePackPop, ResourcePackPush};

        let packet = if id == "serverpack.push" {
            let url = match ctx.get("url") {
                Some(Arg::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let hash = match ctx.get("hash") {
                Some(Arg::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let hash_len = hash.encode_utf16().count();
            if hash_len > 40 {
                let hover = text::Style {
                    hover: Some(std::sync::Arc::new(Text::literal(format!(
                        "Hash is too long (max 40, was {hash_len})"
                    )))),
                    ..text::Style::default()
                };
                return Err(horizon_client::command::CommandError::new(
                    Text::tr("command.failed", &[]).with_style(&hover),
                ));
            }
            let pack_id = match ctx.get("uuid") {
                Some(Arg::Str(s)) => horizon_core::text::parse_java_uuid(s)
                    .unwrap_or_else(|| name_uuid_from_bytes(url.as_bytes())),
                _ => name_uuid_from_bytes(url.as_bytes()),
            };
            C::ResourcePackPush(ResourcePackPush {
                id: pack_id,
                url,
                hash,
                required: false,
                prompt: None,
            })
        } else {
            let pack_id = match ctx.get("uuid") {
                Some(Arg::Str(s)) => horizon_core::text::parse_java_uuid(s),
                _ => None,
            };
            // `popPack` always names a uuid (`Optional.of`); fail rather
            // than pop every pack if it is ever missing here.
            let Some(pack_id) = pack_id else {
                return Err(err("command.failed", &[]));
            };
            C::ResourcePackPop(ResourcePackPop { id: Some(pack_id) })
        };
        // ServerPackCommand.sendToAllConnections: every player in play. The
        // acting player's copy queues with their other packets, as in
        // `play_sound_to`.
        let acting = self.lan_acting;
        let Some(host) = &self.lan else {
            return Ok(0);
        };
        let conns: Vec<u32> = host.hub.online_players().map(|g| g.conn).collect();
        for conn in conns {
            if Some(conn) == acting {
                self.guest_packets.push(packet.clone());
            } else {
                host.hub.send_to(conn, &packet);
            }
        }
        Ok(0)
    }

    // ---- /spawn_armor_trims (development builds) ------------------------------------

    /// The `trim_pattern` or `trim_material` entries under the resources
    /// root, in namespace and file order: each id with its description.
    fn trim_registry_entries(&self, dir: &str) -> Vec<(String, Text)> {
        let mut out = Vec::new();
        let data = self.options.resources.join("data");
        let Ok(namespaces) = std::fs::read_dir(&data) else {
            return out;
        };
        let mut namespaces: Vec<_> = namespaces.flatten().filter(|e| e.path().is_dir()).collect();
        namespaces.sort_by_key(|e| e.file_name());
        for ns in namespaces {
            let ns = ns.file_name().to_string_lossy().into_owned();
            let dir_path = data.join(&ns).join(dir);
            let mut files = Vec::new();
            trim_json_files(&dir_path, &mut files);
            files.sort();
            for path in files {
                let Ok(rel) = path.strip_prefix(&dir_path) else {
                    continue;
                };
                let rel_lossy = rel.to_string_lossy();
                let Some(rel) = rel_lossy.strip_suffix(".json") else {
                    continue;
                };
                let id = format!("{ns}:{}", rel.replace('\\', "/"));
                let description = std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|v| v.get("description").cloned())
                    .map(|v| horizon_client::scoreboard::comp_text(&v))
                    .unwrap_or_else(|| Text::literal(id.clone()));
                out.push((id, description));
            }
        }
        out
    }

    /// `SpawnArmorTrimsCommand.spawnArmorTrims`: a grid of armor stands
    /// around the executing player, each wearing one equippable item with
    /// one trim material and pattern. The stands wearing the first
    /// equippable item are named for their trim and stay visible; the rest
    /// are invisible.
    pub(super) fn cmd_spawn_armor_trims(&mut self, id: &str, ctx: &Context) -> R<i32> {
        use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS};
        use horizon_items::item_data::trim::Holder;

        // `getPlayerOrException`, evaluated before the pattern lookup.
        self.implied(true)?;
        let mut materials = self.trim_registry_entries("trim_material");
        materials.sort_by_key(|(name, _)| trim_order(&VANILLA_TRIM_MATERIALS, name));
        let mut patterns = self.trim_registry_entries("trim_pattern");
        patterns.sort_by_key(|(name, _)| trim_order(&VANILLA_TRIM_PATTERNS, name));
        if id == "spawn_armor_trims.pattern" {
            let wanted = match ctx.get("pattern") {
                Some(Arg::Resource(name)) => name.clone(),
                _ => String::new(),
            };
            // `ResourceKeyArgument.getRegistryKey`: an unregistered pattern fails.
            let Some(at) = patterns.iter().position(|(name, _)| name == &wanted) else {
                return Err(horizon_client::command::CommandError::new(Text::literal(
                    format!("Invalid pattern {wanted}"),
                )));
            };
            let only = patterns.remove(at);
            patterns = vec![only];
        }
        // `findEquippableItemsWithAssets`: a humanoid-armor slot and an
        // equipment asset, in the item registry's order.
        let equippable: Vec<(String, usize)> = {
            let items = self.items();
            let mut out = Vec::new();
            for item in &items.registry_order {
                let Some(info) = items.get(item) else {
                    continue;
                };
                let Some(slot) = info.equip_slot.as_deref() else {
                    continue;
                };
                if !info
                    .equip_asset
                    .as_deref()
                    .is_some_and(|asset| !asset.is_empty())
                {
                    continue;
                }
                let slot = match slot {
                    "head" => HEAD,
                    "chest" => CHEST,
                    "legs" => LEGS,
                    "feet" => FEET,
                    _ => continue,
                };
                out.push((item.to_string(), slot));
            }
            out
        };
        let pos = self.source_position();
        let yaw = self.source_rotation()[0];
        // `Direction.getNearest(yRot)`: BY_2D south, west, north, east.
        let (dx, dz) = match ((yaw / 90.0 + 0.5).floor() as i32).rem_euclid(4) {
            0 => (0, 1),
            1 => (-1, 0),
            2 => (0, -1),
            _ => (1, 0),
        };
        let origin = [
            pos[0].floor() as i32 + dx * 5,
            pos[1].floor() as i32,
            pos[2].floor() as i32 + dz * 5,
        ];
        for (material_index, (material, material_desc)) in materials.iter().enumerate() {
            let material_style = material_desc
                .spans
                .first()
                .map(|s| s.style.clone())
                .unwrap_or_default();
            for (pattern_index, (pattern, pattern_desc)) in patterns.iter().enumerate() {
                let trim = (
                    Holder::Named(material.as_str().into()),
                    Holder::Named(pattern.as_str().into()),
                );
                for (item_index, (item, slot)) in equippable.iter().enumerate() {
                    let at = horizon_core::geometry::Vec3::new(
                        f64::from(origin[0]) + 0.5 - item_index as f64 * 3.0,
                        f64::from(origin[1]) + 0.5 + material_index as f64 * 3.0,
                        f64::from(origin[2]) + 0.5 + pattern_index as f64 * 10.0,
                    );
                    self.next_entity += 1;
                    let (_, uuid) = horizon_client::mobs::living_random();
                    self.persist.uuids.insert(self.next_entity, uuid);
                    let mut stand =
                        horizon_client::entities::ArmorStand::new(self.next_entity, at, 180.0);
                    stand.no_gravity = true;
                    let mut stack = horizon_client::items::ItemStack::new(item, 1);
                    stack.data_mut().trim = Some(trim.clone());
                    stand.equipment.set(*slot, Some(stack));
                    if item_index == 0 {
                        stand.custom_name = Some(
                            pattern_desc
                                .clone()
                                .with_style(&material_style)
                                .append(Text::literal(" & "))
                                .append(material_desc.clone()),
                        );
                        stand.name_visible = true;
                    } else {
                        stand.invisible = true;
                    }
                    self.armor_stands.push(stand);
                }
            }
        }
        self.feedback(Text::literal(
            "Armorstands with trimmed armor spawned around you",
        ));
        Ok(1)
    }

    // ---- sounds -----------------------------------------------------------------------

    pub(super) fn cmd_playsound(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::sound::playsound(self, ctx)
    }
    /// `ClientboundSoundPacket` to one player: a guest's connection is sent
    /// it; the window's own player plays it. `/playsound` and a native mod's
    /// `PlayerRef::play_sound` both send through here.
    pub(in crate::game) fn play_sound_to(
        &mut self,
        t: Target,
        sound: &str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        source: usize,
        seed: i64,
    ) {
        let guest = match t {
            Target::Guest(conn) => Some(conn),
            _ => self.lan_acting,
        };
        match guest.and_then(|conn| Some((conn, self.lan.as_ref()?))) {
            Some((conn, host)) => {
                let packet = host
                    .hub
                    .sound_packet(sound, at, volume, pitch, source as i32, seed);
                if t == Target::Player {
                    self.guest_packets.push(packet);
                } else {
                    host.hub.send_to(conn, &packet);
                }
            }
            None => {
                // PlaySoundCommand sends one packet per target and never a
                // level sound: this client's own player plays it from the
                // same seed, and it is not captured for the guests.
                let capture = self.audio.capture.take();
                self.audio
                    .play_seeded(sound, Some(at), volume, pitch, seed, Some(source));
                self.audio.capture = capture;
            }
        }
    }
    /// `StopSoundCommand`: each target's connection gets the packet; the
    /// window's own player stops its sounds. `/stopsound` and a native mod's
    /// `PlayerRef::stop_sound` both send through here.
    pub(in crate::game) fn stop_sound_for(
        &mut self,
        targets: &[Target],
        sound: Option<&str>,
        source: Option<usize>,
    ) {
        let packet = C::StopSound(play::StopSound {
            source: source.map(|s| s as i32),
            sound: sound.map(str::to_owned),
        });
        for &t in targets {
            match t {
                Target::Player if self.lan_acting.is_some() => {
                    self.guest_packets.push(packet.clone());
                }
                Target::Player => self.audio.stop_sounds(sound, source),
                Target::Guest(conn) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
    pub(super) fn cmd_stopsound(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::sound::stopsound(self, ctx)
    }

    // ---- /particle ----------------------------------------------------------------------

    pub(super) fn cmd_particle(&mut self, ctx: &Context) -> R<i32> {
        use horizon_client::particles::{ParticleOptions, ParticleType};
        let Some(Arg::Str(spec)) = ctx.get("name").cloned() else {
            return Ok(0);
        };
        // ParticleArgument: `id` then optional SNBT options (`dust{color:[1,0,0],scale:2}`).
        let (name, options_text) = match spec.find('{') {
            Some(i) => (&spec[..i], &spec[i..]),
            None => (spec.as_str(), ""),
        };
        let ty = ParticleType::from_name(name).ok_or_else(|| err("particle.notFound", &[&name]))?;
        let opts = match horizon_client::command::snbt::parse_fully(options_text) {
            Ok(Tag::Compound(c)) if !options_text.is_empty() => Some(c),
            _ => None,
        };
        let field = |key: &str| opts.as_ref().and_then(|c| c.get(&key.into()).cloned());
        // The block state of a block particle, for its packet.
        let mut block_state = None;
        let options = match ty {
            // ItemParticleOption: a bare item id, or a stack template
            // {id, count, components}. The stack rides along for the packet
            // (`ItemParticleOption`'s template), the layers for the local draw.
            ParticleType::Item => {
                let Some(stack) =
                    field("item").and_then(|t| crate::game::potions::item_particle_stack(&t))
                else {
                    return Err(particle_invalid_options(&self.ui.registries, ty, &opts));
                };
                ParticleOptions {
                    item_stack: Some(stack.clone()),
                    ..self.item_particle(&stack)
                }
            }
            ParticleType::ItemSlime | ParticleType::ItemSnowball | ParticleType::ItemCobweb => {
                self.ensure_item_particle_sprites();
                ParticleOptions::simple(ty)
            }
            ParticleType::Block
            | ParticleType::BlockCrumble
            | ParticleType::FallingDust
            | ParticleType::DustPillar
            | ParticleType::BlockMarker => {
                // BlockParticleOption: a block id, or {id, properties}.
                let Some(text) = field("block_state")
                    .as_ref()
                    .and_then(crate::game::potions::block_state_text)
                else {
                    return Err(particle_invalid_options(&self.ui.registries, ty, &opts));
                };
                let mut reader = horizon_client::command::Reader::new(&text);
                let block = horizon_client::command::args::ArgType::BlockState
                    .parse(&mut reader, &self.ui.registries);
                match block {
                    Ok(Arg::Block(b)) => {
                        let state = self.block_state(&b)?;
                        block_state = Some(state);
                        let at = self
                            .position_arg(ctx, "pos")
                            .unwrap_or_else(|| self.source_position())
                            .map(|c| c.floor() as i32);
                        let (sprite, tint) = self
                            .particle_sprite(state, at)
                            .unwrap_or_else(|| ("block/stone".into(), 0xFFFFFF));
                        ParticleOptions::block(ty, sprite, tint)
                    }
                    Ok(_) => return Err(particle_invalid_options(&self.ui.registries, ty, &opts)),
                    Err(e) => return Err(e),
                }
            }
            ParticleType::BubbleColumnUp if options_text.is_empty() => {
                ParticleOptions::bubble_column_up(0.0)
            }
            // Every other type with options decodes its own codec
            // (`ParticleTypes.CODEC`): dust, spells, trail, vibration, sculk
            // charge, shriek, geysers. A type without options keeps the
            // defaults; one whose codec refuses its options (and so would
            // draw nothing) is an error, as `ParticleArgument` reports it.
            _ => match opts.as_ref() {
                None if options_text.is_empty() && !particle_needs_options(ty) => {
                    ParticleOptions::simple(ty)
                }
                None => return Err(particle_invalid_options(&self.ui.registries, ty, &opts)),
                // Options were given and the type's codec refuses them: no
                // particle, whatever the type (`effect`'s all-optional codec
                // included) -- never a default drawn as success.
                Some(c) => match crate::game::potions::particle_options(ty, c) {
                    Some(options) => options,
                    None => return Err(particle_invalid_options(&self.ui.registries, ty, &opts)),
                },
            },
        };
        let pos = self
            .position_arg(ctx, "pos")
            .unwrap_or_else(|| self.source_position());
        // Vec3Argument.getVec3: the spread as given (relative parts from the
        // source), not a position to measure from the source.
        let delta = self.position_arg(ctx, "delta").unwrap_or([0.0; 3]);
        let speed = match ctx.get("speed") {
            Some(Arg::Float(v)) => *v,
            _ => 0.0,
        };
        let count = match ctx.get("count") {
            Some(Arg::Int(c)) => *c,
            _ => 0,
        };
        // ParticleCommand.sendParticles: the viewers it reached, each within
        // 32 blocks (512 with `force`) of the particle's block centre.
        // Without viewers, every player (PlayerList.getPlayers).
        let viewers = if ctx.get("viewers").is_some() {
            self.entities(ctx, "viewers", true)?
        } else {
            let acting = self.lan_acting;
            let guests = self.lan.iter().flat_map(|h| h.hub.online_players());
            self.player
                .as_ref()
                .filter(|_| !self.lan_acting_fake)
                .map(|_| Target::Player)
                .into_iter()
                .chain(
                    guests
                        .filter(|g| Some(g.conn) != acting)
                        .map(|g| Target::Guest(g.conn)),
                )
                .collect()
        };
        let force = ctx.has("force");
        let limit = if force { 512.0 } else { 32.0 };
        let reached: Vec<Target> = viewers
            .into_iter()
            .filter(|&t| {
                self.target_position(t).is_some_and(|p| {
                    let c = p.map(|v| v.floor() + 0.5);
                    (c[0] - pos[0]).powi(2) + (c[1] - pos[1]).powi(2) + (c[2] - pos[2]).powi(2)
                        < limit * limit
                })
            })
            .collect();
        if reached.is_empty() {
            return Err(err("commands.particle.failed", &[]));
        }
        // ServerLevel.sendParticles: each viewer a server serves is sent the
        // particles (the player in place too when it is a guest); the
        // window's own player draws them.
        let packet = self
            .network_particle(&options, block_state)
            .map(|particle| {
                C::LevelParticles(play::LevelParticles {
                    particle,
                    override_limiter: force,
                    always_show: false,
                    pos,
                    dist: delta.map(|d| d as f32),
                    max_speed: [speed; 3],
                    count: count.max(0),
                    randomization: 0,
                })
            });
        let mut local = false;
        for &t in &reached {
            match (t, &packet) {
                (Target::Player, Some(p)) if self.lan_acting.is_some() => {
                    self.guest_packets.push(p.clone());
                }
                (Target::Player, _) => local = true,
                (Target::Guest(conn), Some(p)) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, p);
                    }
                }
                _ => {}
            }
        }
        let reached = reached.len() as i32;
        if !local {
        } else if count <= 0 {
            // handleParticleEvent, count 0: one particle, the speed times
            // the delta as velocity (both sent as floats, multiplied as floats).
            self.particles
                .create(&options, pos, delta.map(|d| f64::from(speed * d as f32)));
        } else {
            for _ in 0..count {
                let r = self.particles.random();
                let p = [
                    pos[0] + r.next_gaussian() * delta[0],
                    pos[1] + r.next_gaussian() * delta[1],
                    pos[2] + r.next_gaussian() * delta[2],
                ];
                let v = [
                    r.next_gaussian() * f64::from(speed),
                    r.next_gaussian() * f64::from(speed),
                    r.next_gaussian() * f64::from(speed),
                ];
                self.particles.create(&options, p, v);
            }
        }
        self.feedback(Text::translate(
            "commands.particle.success",
            // ParticleCommand.sendParticles: the type's registry key, not the
            // text the player typed.
            &[Text::literal(ty.id())],
        ));
        Ok(reached)
    }

    /// `PoiTypes`: the point of interest type of a block state.
    pub(in crate::game) fn poi_type(
        &self,
        state: horizon_world::registry::BlockStateId,
    ) -> Option<&str> {
        let table = &self.stations().professions;
        let state = self.pack.assets.registry.state(state)?;
        table.pois.name(table.pois.classify(state)?)
    }
}

/// A `CommandError` whose message is a translation with component arguments.
fn text_error(key: &str, args: &[Text]) -> horizon_client::command::CommandError {
    horizon_client::command::CommandError::new(Text::translate(key, args))
}

/// `Entity.lookAt`: yaw and pitch from `from` towards `to`, the yaw wrapped
/// to -180..180 as `Mth.wrapDegrees` does.
pub(super) fn look_at(from: [f64; 3], to: [f64; 3]) -> [f32; 2] {
    let (dx, dy, dz) = (to[0] - from[0], to[1] - from[1], to[2] - from[2]);
    let horizontal = (dx * dx + dz * dz).sqrt();
    // `Entity.lookAt`: `Mth.atan2` times the folded `Mth.RAD_TO_DEG`, cast
    // to float, then `Mth.wrapDegrees`, as `CommandSourceStack.facing` does.
    let pitch = wrap_degrees(-trig::atan2_degrees(dy, horizontal));
    let yaw = wrap_degrees(trig::atan2_degrees(dz, dx) - 90.0);
    [yaw, pitch]
}

include!("world_cmds/damage.rs");
include!("world_cmds/attribute.rs");
include!("world_cmds/ride.rs");
include!("world_cmds/spreadplayers.rs");

#[cfg(test)]
#[path = "playsound_command_tests.rs"]
mod playsound_command_tests;

#[cfg(test)]
#[path = "attribute_missing_tests.rs"]
mod attribute_missing_tests;

#[cfg(test)]
#[path = "stand_effect_tests.rs"]
mod stand_effect_tests;

#[cfg(test)]
#[path = "swing_command_tests.rs"]
mod swing_command_tests;

#[cfg(test)]
#[path = "serverpack_command_tests.rs"]
mod serverpack_command_tests;

#[cfg(test)]
#[path = "spawn_armor_trims_command_tests.rs"]
mod spawn_armor_trims_command_tests;

#[cfg(test)]
mod allay_owner_damage_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod vehicle_damage_command_tests;

#[cfg(test)]
#[path = "quiet_damage_tests.rs"]
mod quiet_damage_tests;

#[cfg(test)]
#[path = "particle_command_tests.rs"]
mod particle_command_tests;

#[cfg(test)]
#[path = "attribute_tests.rs"]
mod attribute_tests;

#[cfg(test)]
mod attribute_modifier_command_tests;

#[cfg(test)]
#[path = "attribute_equipment_tests.rs"]
mod attribute_equipment_tests;

#[cfg(test)]
#[path = "guest_vehicle_relation_tests.rs"]
mod guest_vehicle_relation_tests;
