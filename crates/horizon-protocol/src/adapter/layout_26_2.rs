//! The pinned (26.3) clientbound packets a 26.2 client reads in another layout, written in 26.2's: the
//! mirror of `translate`'s 26.2 readers for a [`super::ClientSession`] (roadmap `older-clients`). Registry ids
//! inside these packets are renumbered here too, since they never reach the id layer's generic rewrite.
//!
//! On by default ([`set_enabled`] switches it off): the older steps ([`super::client_session`]'s `step_26_1` and
//! below) read these packets in 26.2's layout, and a 26.2 client reads no other (jars of 26.2 and 26.3 compared:
//! `DisplayInfo` writes its tab position inside the display in 26.2 and `CommonPlayerSpawnInfo` its game types as
//! bytes; the `map_decoration_type` and `custom_stat` registries differ in their numbering).
use std::sync::atomic::{AtomicBool, Ordering};

use super::ids::{
    self, Ids, STAT_CUSTOM, STAT_KILLED, STAT_KILLED_BY, STAT_MINED, Way, down_or_substitute,
};
use super::pinned_ids::item::BARRIER;
use crate::{
    Result, State,
    buf::{Codec, Reader, Writer},
    ids as packet_ids,
    packets::{configuration, play},
};

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether clients through 26.2 get these packets in 26.2's layout.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Release);
}
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

/// What becomes of a pinned clientbound payload rewritten here.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// Not one of the packets this layer rewrites.
    Untouched,
    Rewritten(Vec<u8>),
    /// The client has nothing to read it as.
    Dropped,
}

/// The pinned `payload` of packet `id` in `state`, as a 26.2 client (`ids`) reads it.
pub fn clientbound(
    ids: &'static Ids,
    state: State,
    id: i32,
    payload: &[u8],
    biome_bits: u8,
) -> Result<Out> {
    use packet_ids::play::clientbound as cb;
    Ok(match (state, id) {
        (State::Configuration, packet_ids::configuration::clientbound::REGISTRY_DATA) => {
            registry_data(payload)?
        }
        (State::Play, cb::LOGIN) => Out::Rewritten(login(payload)?),
        (State::Play, cb::RESPAWN) => Out::Rewritten(respawn(payload)?),
        (State::Play, cb::UPDATE_ADVANCEMENTS) => Out::Rewritten(advancements(ids, payload)?),
        (State::Play, cb::MAP_ITEM_DATA) => Out::Rewritten(map_item_data(ids, payload)?),
        (State::Play, cb::AWARD_STATS) => Out::Rewritten(award_stats(ids, payload)?),
        (State::Play, cb::LEVEL_CHUNK_WITH_LIGHT) => {
            Out::Rewritten(level_chunk(payload, biome_bits)?)
        }
        (State::Play, cb::CHUNKS_BIOMES) => Out::Rewritten(chunks_biomes(payload, biome_bits)?),
        _ => Out::Untouched,
    })
}

/// Synchronized registries 26.3 added (RegistryDataLoader.SYNCHRONIZED_REGISTRIES of both jars compared):
/// 26.2 has no codec for their entries.
pub(crate) const NEW_REGISTRIES: [&str; 3] = [
    "minecraft:decorated_pot_pattern",
    "minecraft:block_transformer",
    "minecraft:worldgen/block_state_provider",
];

/// A registry 26.2 doesn't synchronize is not sent; the others pass as they are (unknown fields in an
/// entry's NBT are left to 26.2's record codecs, which read past them).
fn registry_data(payload: &[u8]) -> Result<Out> {
    let p = configuration::RegistryData::read(&mut Reader::new(payload))?;
    Ok(if NEW_REGISTRIES.contains(&p.registry.as_str()) {
        Out::Dropped
    } else {
        Out::Untouched
    })
}

/// 26.2's CommonPlayerSpawnInfo: the game types as bytes, -1 for no previous one (26.3: VarInts, the
/// optional one as id + 1), and the hashed seed and `isDebug` 26.4 dropped ([`super::client_session`]'s
/// `spawn_info_26_3` says why they are 0 and false).
fn spawn_info(s: &play::SpawnInfo, w: &mut Writer) {
    w.varint(s.dimension_type);
    w.string(&s.dimension);
    w.i64(0);
    w.i8(s.game_type as i8);
    w.i8(s.previous_game_type.map_or(-1, |g| g as i8));
    w.bool(false);
    w.bool(s.flat);
    <crate::buf::Opt<play::GlobalPos>>::write(&s.last_death, w);
    w.varint(s.portal_cooldown);
    w.varint(s.sea_level);
}

fn login(payload: &[u8]) -> Result<Vec<u8>> {
    let l = play::Login::read(&mut Reader::new(payload))?;
    let mut w = Writer::new();
    w.i32(l.player_id);
    w.bool(l.hardcore);
    w.varint(l.levels.len() as i32);
    l.levels.iter().for_each(|s| w.string(s));
    w.varint(l.max_players);
    w.varint(l.chunk_radius);
    w.varint(l.simulation_distance);
    w.bool(l.reduced_debug_info);
    w.bool(l.show_death_screen);
    w.bool(l.limited_crafting);
    spawn_info(&l.spawn, &mut w);
    w.bool(l.online_mode);
    w.bool(l.enforces_secure_chat);
    Ok(w.data)
}

fn respawn(payload: &[u8]) -> Result<Vec<u8>> {
    let p = play::Respawn::read(&mut Reader::new(payload))?;
    let mut w = Writer::new();
    spawn_info(&p.spawn, &mut w);
    w.i8(p.keep);
    Ok(w.data)
}

/// 26.4 stores one biome per block. Clients through 26.2 still read one biome per quart cell.
fn level_chunk(payload: &[u8], biome_bits: u8) -> Result<Vec<u8>> {
    let mut p = play::LevelChunkWithLight::read(&mut Reader::new(payload))?;
    let mut r = Reader::new(&p.chunk.buffer);
    let mut sections = Vec::new();
    while r.remaining() > 0 {
        let mut section = crate::chunk::Section::read(&mut r, 0, 0)?;
        section.biomes = crate::chunk::noise_biomes_of(&section.biomes, biome_bits);
        sections.push(section);
    }
    p.chunk.buffer = crate::chunk::ChunkData::from_sections(&sections);
    let mut w = Writer::new();
    play::LevelChunkWithLight::write(&p, &mut w);
    Ok(w.data)
}

fn chunks_biomes(payload: &[u8], biome_bits: u8) -> Result<Vec<u8>> {
    let mut p = play::ChunksBiomes::read(&mut Reader::new(payload))?;
    for chunk in &mut p.chunks {
        let mut r = Reader::new(&chunk.buffer);
        let mut biomes = Vec::new();
        while r.remaining() > 0 {
            let blocks =
                crate::chunk::Paletted::read(&mut r, crate::chunk::Strategy::BlockBiomes, 0)?;
            biomes.push(crate::chunk::noise_biomes_of(&blocks, biome_bits));
        }
        *chunk = play::ChunkBiomeData::from_biomes(chunk.pos, &biomes);
    }
    let mut w = Writer::new();
    play::ChunksBiomes::write(&p, &mut w);
    Ok(w.data)
}

/// 26.3 sends an advancement's tab position after the whole advancement; 26.2 inside its display, after
/// the background (an advancement without a display has none). The icon takes the client's item ids.
pub(super) fn advancements(ids: &'static Ids, payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.bool(r.bool()?);
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        w.string(&r.string(32767)?);
        let parent = r.bool()?;
        w.bool(parent);
        if parent {
            w.string(&r.string(32767)?);
        }
        // The display waits for the position, which comes last in 26.3.
        let mut display = None;
        if r.bool()? {
            let mut d = Writer::new();
            // Title and description take the pre-1.21.5 event spelling for those clients
            // (the 1.21.4 step's text conversion never sees this packet: it is rewritten here).
            for _ in 0..2 {
                let mut text = r.nbt()?;
                if ids.quirks.components_before_1_21_5 {
                    crate::adapter::client_session::text_down::component_down(&mut text);
                }
                d.nbt(&text);
            }
            let mut icon = crate::item::Template::read(&mut r)?;
            // An icon the client has no item for, nor a stand-in, would be written as an empty stack, which
            // the clients through 1.21.1 refuse: a barrier, which every release has.
            if down_or_substitute(ids.item, ids.substitutes.item, icon.item).is_none() {
                icon = crate::item::Stack::new(BARRIER, 1);
            }
            {
                let _down = ids::renumbering(ids, Way::Down);
                crate::item::Template::write(&icon, &mut d);
            }
            d.varint(r.varint()?);
            let flags = r.i32()?;
            d.i32(flags);
            if flags & 1 != 0 {
                d.string(&r.string(32767)?);
            }
            display = Some(d.data);
        }
        let mut rest = Writer::new();
        let groups = r.count(r.remaining())?;
        rest.varint(groups as i32);
        for _ in 0..groups {
            let k = r.count(r.remaining())?;
            rest.varint(k as i32);
            for _ in 0..k {
                rest.string(&r.string(32767)?);
            }
        }
        rest.bool(r.bool()?);
        let (x, y) = (r.f32()?, r.f32()?);
        w.bool(display.is_some());
        if let Some(d) = display {
            w.bytes(&d);
            w.f32(x);
            w.f32(y);
        }
        w.bytes(&rest.data);
    }
    w.bytes(r.rest());
    Ok(w.data)
}

/// `brigadier:string`, the same id in 26.2 and 26.3.
const STRING_PARSER: i32 = 5;

/// Each argument node's parser in the client's numbering (`ids`). A parser the client lacks, or a registry
/// argument naming a registry it lacks (`absent`, e.g. `/time`'s `minecraft:world_clock` for 1.21.11), becomes
/// a string (a greedy one on a node nothing follows, a word otherwise) whose suggestions the client asks the
/// server for, so the command still parses on the client and the server checks the argument. Every release
/// before the pinned one gets this, whatever [`enabled`] says: a parser id or registry the client can't
/// resolve fails its whole `commands` packet and ends the login.
pub(super) fn commands(
    ids: &Ids,
    absent: impl Fn(&str) -> bool,
    payload: &[u8],
) -> Result<Vec<u8>> {
    let mut tree = play::Commands::read(&mut Reader::new(payload))?;
    for node in &mut tree.nodes {
        let Some((parser, props)) = node.parser.as_ref() else {
            continue;
        };
        let parser = *parser;
        let lacks_registry = match play::ArgumentProperties::decode(parser, props) {
            Ok(play::ArgumentProperties::Registry(name)) => absent(&if name.contains(':') {
                name
            } else {
                format!("minecraft:{name}")
            }),
            _ => false,
        };
        let name = play::ARGUMENT_TYPES[parser as usize];
        let old = match name {
            "minecraft:word" | "minecraft:quoted_string" | "minecraft:greedy_string" => {
                Some(STRING_PARSER)
            }
            // Older clients have no time maximum or uncentred coordinate parser. Keep the
            // command usable as a server-checked string rather than validating it differently.
            "minecraft:time" => match play::ArgumentProperties::decode(parser, props) {
                Ok(play::ArgumentProperties::Time { max: None, .. }) => {
                    ids.command_argument_type.down(parser)
                }
                _ => None,
            },
            "minecraft:vec2" | "minecraft:vec3" => {
                match play::ArgumentProperties::decode(parser, props) {
                    Ok(play::ArgumentProperties::Vec2 {
                        center_correct: true,
                    })
                    | Ok(play::ArgumentProperties::Vec3 {
                        center_correct: true,
                    }) => ids.command_argument_type.down(parser),
                    _ => None,
                }
            }
            _ => ids.command_argument_type.down(parser),
        };
        match old.filter(|_| !lacks_registry) {
            Some(old) => {
                if let Some(p) = &mut node.parser {
                    p.0 = old;
                    if old == STRING_PARSER {
                        p.1 = vec![match name {
                            "minecraft:quoted_string" => 1,
                            "minecraft:greedy_string" => 2,
                            _ => 0,
                        }];
                    } else if name == "minecraft:time" {
                        let min = match play::ArgumentProperties::decode(parser, &p.1) {
                            Ok(play::ArgumentProperties::Time { min, .. }) => {
                                min.unwrap_or(i32::MIN)
                            }
                            _ => 0,
                        };
                        let mut w = Writer::new();
                        w.i32(min);
                        p.1 = w.data;
                    } else if matches!(name, "minecraft:vec2" | "minecraft:vec3")
                        || play::ArgumentProperties::uses_context(name)
                    {
                        p.1.clear();
                    }
                }
            }
            None => {
                let kind = if node.children.is_empty() { 2 } else { 0 };
                node.parser = Some((STRING_PARSER, vec![kind]));
                node.suggestions = Some(play::NodeSuggestions::ask_server());
            }
        }
    }
    let mut w = Writer::new();
    tree.write_before_26_4(&mut w);
    Ok(w.data)
}

/// Map decorations in 26.2's `map_decoration_type` numbering; one it lacks isn't drawn.
fn map_item_data(ids: &Ids, payload: &[u8]) -> Result<Vec<u8>> {
    let mut p = play::MapItemData::read(&mut Reader::new(payload))?;
    if let Some(decorations) = &mut p.decorations {
        decorations.retain_mut(|d| {
            ids.map_decoration_type
                .down(d.kind)
                .map(|k| d.kind = k)
                .is_some()
        });
    }
    let mut w = Writer::new();
    play::MapItemData::write(&p, &mut w);
    Ok(w.data)
}

/// Stats with their type and value in 26.2's numbering; one naming what 26.2 lacks isn't sent.
fn award_stats(ids: &Ids, payload: &[u8]) -> Result<Vec<u8>> {
    let mut p = play::AwardStats::read(&mut Reader::new(payload))?;
    p.stats.retain_mut(|(kind, value, _)| {
        let renumbered = match *kind {
            STAT_MINED => ids.block.down(*value),
            STAT_KILLED | STAT_KILLED_BY => ids.entity_type.down(*value),
            STAT_CUSTOM => ids.custom_stat.down(*value),
            // crafted, used, broken, picked_up, dropped
            _ => down_or_substitute(ids.item, ids.substitutes.item, *value),
        };
        match (ids.stat_type.down(*kind), renumbered) {
            (Some(k), Some(v)) => {
                (*kind, *value) = (k, v);
                true
            }
            _ => false,
        }
    });
    let mut w = Writer::new();
    play::AwardStats::write(&p, &mut w);
    Ok(w.data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::ServerVersion;

    fn ids() -> &'static Ids {
        ServerVersion::V26_2.ids().unwrap()
    }

    fn spawn(previous: Option<i32>) -> play::SpawnInfo {
        play::SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            game_type: 1,
            previous_game_type: previous,
            flat: true,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        }
    }

    #[test]
    fn respawn_game_types_are_bytes_again() {
        for previous in [None, Some(3)] {
            let mut w = Writer::new();
            play::Respawn::write(
                &play::Respawn {
                    spawn: spawn(previous),
                    keep: 3,
                },
                &mut w,
            );
            let body = respawn(&w.data).unwrap();
            // 26.2's own reader (translate's spawn_info) brings it back.
            let back = super::super::translate::tests_support::respawn_26_2(&body).unwrap();
            let p = play::Respawn::read(&mut Reader::new(&back)).unwrap();
            assert_eq!(p.spawn, spawn(previous));
            assert_eq!(p.keep, 3);
        }
    }

    #[test]
    fn login_reads_back_with_26_2_s_reader() {
        let login_packet = play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 10,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn(None),
            online_mode: true,
            enforces_secure_chat: false,
        };
        let mut w = Writer::new();
        play::Login::write(&login_packet, &mut w);
        let body = login(&w.data).unwrap();
        let back = super::super::translate::tests_support::login_26_2(&body).unwrap();
        assert_eq!(
            play::Login::read(&mut Reader::new(&back)).unwrap(),
            login_packet
        );
    }

    #[test]
    fn an_advancement_s_position_goes_back_into_its_display() {
        // One advancement with a display (diamond icon, no background) at (2.5, -1), one without at (0, 0).
        let mut w = Writer::new();
        w.bool(true);
        w.varint(2);
        for (id, display) in [("minecraft:a", true), ("minecraft:b", false)] {
            w.string(id);
            w.bool(false);
            w.bool(display);
            if display {
                w.nbt(&horizon_core::nbt::Tag::String("T".into()));
                w.nbt(&horizon_core::nbt::Tag::String("D".into()));
                crate::item::Template::write(&crate::item::Stack::new(1035, 1), &mut w);
                w.varint(0);
                w.i32(2);
            }
            w.varint(1);
            w.varint(1);
            w.string("done");
            w.bool(false);
            w.f32(if display { 2.5 } else { 0.0 });
            w.f32(if display { -1.0 } else { 0.0 });
        }
        w.varint(0);
        w.varint(0);
        w.bool(true);
        let body = advancements(ids(), &w.data).unwrap();
        let back = super::super::translate::tests_support::advancements_26_2(ids(), &body).unwrap();
        // Read back with 26.2's reader the icon is the pinned diamond again (926 in 26.2).
        assert_eq!(back, w.data);
    }

    /// An icon the client lacks and has no stand-in for (cinnabar, pinned 40) is a barrier, not an empty stack
    /// (1.20.5 to 1.21.1 refuse one); an item with a stand-in or a number keeps its own.
    #[test]
    fn an_advancement_icon_without_a_counterpart_is_a_barrier() {
        let ids = ServerVersion::V1_21_1.ids().unwrap();
        let body = |icon: i32| {
            let mut w = Writer::new();
            w.bool(true);
            w.varint(1);
            w.string("minecraft:a");
            w.bool(false);
            w.bool(true);
            w.nbt(&horizon_core::nbt::Tag::String("T".into()));
            w.nbt(&horizon_core::nbt::Tag::String("D".into()));
            crate::item::Template::write(&crate::item::Stack::new(icon, 1), &mut w);
            w.varint(0);
            w.i32(0);
            w.varint(0);
            w.bool(false);
            w.f32(0.0);
            w.f32(0.0);
            w.varint(0);
            w.varint(0);
            w.bool(true);
            advancements(ids, &w.data).unwrap()
        };
        // The icon after the two texts: count, item, no added, no removed (1.21.1 writes the count first).
        let icon = |b: &[u8]| {
            let mut r = Reader::new(b);
            r.bool().unwrap();
            r.varint().unwrap();
            r.string(64).unwrap();
            r.bool().unwrap();
            r.bool().unwrap();
            r.nbt().unwrap();
            r.nbt().unwrap();
            [(); 4].map(|_| r.varint().unwrap())
        };
        // Cinnabar (52) is new in 26.x; the barrier is 594 pinned. 1.21.1's barrier is 443, stone is 1,
        // the diamond (1035 pinned) 805.
        assert_eq!(icon(&body(52)), [1, 443, 0, 0]);
        assert_eq!(icon(&body(594)), [1, 443, 0, 0]);
        assert_eq!(icon(&body(1)), [1, 1, 0, 0]);
        assert_eq!(icon(&body(1035)), [1, 805, 0, 0]);
    }

    #[test]
    fn a_26_3_only_parser_becomes_a_string_and_others_shift_down() {
        let node =
            |kind: u8, children: Vec<i32>, parser: Option<(i32, Vec<u8>)>| play::CommandNode {
                kind,
                executable: true,
                restricted: false,
                children,
                redirect: None,
                name: if kind == 0 { String::new() } else { "x".into() },
                parser,
                suggestions: None,
            };
        let uuid = play::ARGUMENT_TYPES
            .iter()
            .position(|&n| n == "minecraft:uuid")
            .unwrap() as i32;
        let tree = play::Commands {
            nodes: vec![
                node(0, vec![1, 2], None),
                node(2, vec![], Some((uuid, vec![]))),
                node(2, vec![], Some((24, vec![0]))), // minecraft:integer, no bounds
            ],
            root: 0,
        };
        let mut w = Writer::new();
        play::Commands::write(&tree, &mut w);
        let body = commands(ids(), |_| false, &w.data).unwrap();
        let _up = ids::renumbering(ids(), Way::Up);
        let out = play::Commands::read(&mut Reader::new(&body)).unwrap();
        let uuid_down = ids().command_argument_type.down(uuid);
        match uuid_down {
            // A parser the client lacks becomes a greedy string asking the server.
            None => {
                assert_eq!(out.nodes[1].parser, Some((20, Vec::new())));
                assert_eq!(
                    out.nodes[1].suggestions,
                    Some(play::NodeSuggestions::ask_server())
                );
            }
            Some(_) => assert_eq!(out.nodes[1].parser.as_ref().unwrap().0, uuid),
        }
        assert_eq!(out.nodes[2].parser, Some((24, vec![0])));
    }

    #[test]
    fn new_argument_layouts_are_written_for_a_26_2_client() {
        let node = |parser: (i32, Vec<u8>)| play::CommandNode {
            kind: 2,
            executable: true,
            restricted: false,
            children: Vec::new(),
            redirect: None,
            name: "x".into(),
            parser: Some(parser),
            suggestions: None,
        };
        let tree = play::Commands {
            nodes: vec![
                play::CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![1, 2, 3, 4, 5],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
                node((42, Vec::new())),          // quoted string
                node((20, Vec::new())),          // greedy string
                node((58, vec![1, 0, 0, 0, 1])), // time, minimum only
                node((60, vec![1])),             // vec2, centred
                node((61, vec![1])),             // vec3, centred
            ],
            root: 0,
        };
        let mut w = Writer::new();
        play::Commands::write(&tree, &mut w);
        let body = commands(ids(), |_| false, &w.data).unwrap();
        let _up = ids::renumbering(ids(), Way::Up);
        let back = play::Commands::read(&mut Reader::new(&body)).unwrap();
        assert_eq!(back, tree);
    }

    #[test]
    fn a_registry_argument_the_client_lacks_becomes_a_string() {
        let resource = play::ARGUMENT_TYPES
            .iter()
            .position(|&n| n == "minecraft:resource")
            .unwrap() as i32;
        let registry = |name: &str| {
            let mut w = Writer::new();
            w.string(name);
            w.data
        };
        let node = |children: Vec<i32>, parser: Option<(i32, Vec<u8>)>| play::CommandNode {
            kind: if parser.is_some() { 2 } else { 0 },
            executable: parser.is_some(),
            restricted: false,
            children,
            redirect: None,
            name: if parser.is_some() {
                "x".into()
            } else {
                String::new()
            },
            parser,
            suggestions: None,
        };
        let tree = play::Commands {
            nodes: vec![
                node(vec![1, 2], None),
                node(vec![], Some((resource, registry("minecraft:world_clock")))),
                node(vec![], Some((resource, registry("minecraft:block")))),
            ],
            root: 0,
        };
        let mut w = Writer::new();
        play::Commands::write(&tree, &mut w);
        // A 1.21.11 client has no world_clock registry: its `commands` packet failed with
        // "Registry minecraft:world_clock not found" and the login ended.
        let body = commands(ids(), |r| r == "minecraft:world_clock", &w.data).unwrap();
        let _up = ids::renumbering(ids(), Way::Up);
        let out = play::Commands::read(&mut Reader::new(&body)).unwrap();
        assert_eq!(out.nodes[1].parser, Some((20, Vec::new())));
        assert_eq!(
            out.nodes[1].suggestions,
            Some(play::NodeSuggestions::ask_server())
        );
        assert_eq!(
            out.nodes[2].parser,
            Some((resource, registry("minecraft:block")))
        );
    }

    #[test]
    fn registries_26_2_lacks_are_not_sent() {
        let data = |registry: &str| {
            let mut w = Writer::new();
            configuration::RegistryData::write(
                &configuration::RegistryData {
                    registry: registry.into(),
                    entries: vec![],
                },
                &mut w,
            );
            registry_data(&w.data).unwrap()
        };
        assert_eq!(data("minecraft:block_transformer"), Out::Dropped);
        assert_eq!(data("minecraft:worldgen/biome"), Out::Untouched);
    }

    #[test]
    fn stats_and_map_decorations_take_26_2_s_ids() {
        let ids = ids();
        // The last pinned custom stat and map decoration are the newest; whatever 26.2 lacks goes.
        let mut w = Writer::new();
        play::AwardStats::write(
            &play::AwardStats {
                stats: vec![(STAT_CUSTOM, 0, 5), (STAT_CUSTOM, 77, 1), (1, 1035, 2)],
            },
            &mut w,
        );
        let out = award_stats(ids, &w.data).unwrap();
        let p = play::AwardStats::read(&mut Reader::new(&out)).unwrap();
        let expected: Vec<_> = [(STAT_CUSTOM, 0, 5), (STAT_CUSTOM, 77, 1), (1, 1035, 2)]
            .into_iter()
            .filter_map(|(k, v, n)| {
                let v = match k {
                    STAT_CUSTOM => ids.custom_stat.down(v),
                    _ => ids.item.down(v),
                }?;
                Some((ids.stat_type.down(k)?, v, n))
            })
            .collect();
        assert_eq!(p.stats, expected);
        // diamond: 1035 pinned, 926 in 26.2.
        assert!(p.stats.contains(&(1, 926, 2)));
    }

    #[test]
    fn pot_sides_and_container_slots_take_26_2_s_layout_and_ids() {
        use crate::item::{Component, Stack, Template, component};
        let v26_2 = ids();
        // A pot with a diamond (1035 pinned, 926 in 26.2) at the back, the rest undecorated, and a
        // container holding three diamonds and an empty slot: their pinned bytes.
        let mut pot = Writer::new();
        pot.bool(true);
        Template::write(&Stack::new(1035, 1), &mut pot);
        (0..3).for_each(|_| pot.bool(false));
        let mut container = Writer::new();
        container.varint(2);
        container.bool(true);
        Template::write(&Stack::new(1035, 3), &mut container);
        container.bool(false);
        let mut stack = Stack::new(1035, 1);
        for (kind, bytes) in [
            (component::POT_DECORATIONS, &pot.data),
            (component::CONTAINER, &container.data),
        ] {
            let c = Component::read(kind, &mut Reader::new(bytes)).unwrap();
            stack.added.push((kind, c));
        }
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(v26_2, Way::Down);
            Template::write(&stack, &mut w);
        }
        // Read with 26.2's reader (its quirks, its ids) both come back as they were.
        let back = {
            let _up = ids::renumbering(v26_2, Way::Up);
            Template::read(&mut Reader::new(&w.data)).unwrap()
        };
        assert_eq!(back.item, 1035);
        for (kind, bytes) in [
            (component::POT_DECORATIONS, &pot.data),
            (component::CONTAINER, &container.data),
        ] {
            let mut b = Writer::new();
            back.component(kind).unwrap().write(kind, &mut b);
            assert_eq!(&b.data, bytes, "component {kind}");
        }
    }

    #[test]
    fn older_clients_receive_quart_biomes_for_changed_biome_columns() {
        use crate::adapter::ServerVersion;
        use crate::chunk::{Paletted, Strategy};
        use crate::packets::play::{ChunkBiomeData, ChunksBiomes};

        let values: Vec<i32> = (0..crate::chunk::BLOCKS)
            .map(|i| (i % 101) as i32)
            .collect();
        let blocks = Paletted::from_values(&values, Strategy::BlockBiomes, 7);
        let packet = ChunksBiomes {
            chunks: vec![ChunkBiomeData::from_biomes([3, -2], &[blocks])],
        };
        let mut input = Writer::new();
        ChunksBiomes::write(&packet, &mut input);
        let Out::Rewritten(output) = clientbound(
            ServerVersion::V26_2.ids().unwrap(),
            State::Play,
            packet_ids::play::clientbound::CHUNKS_BIOMES,
            &input.data,
            7,
        )
        .unwrap() else {
            panic!("the biome update must be rewritten")
        };
        let converted = ChunksBiomes::read(&mut Reader::new(&output)).unwrap();
        let biomes = converted.chunks[0].noise_biomes(1, 7).unwrap();
        assert_eq!(biomes[0].bits, 7);
        assert_eq!(biomes[0].get(0), values[(2 << 8) | (2 << 4) | 2]);
    }

    #[test]
    fn a_tag_slot_display_is_a_bare_tag_id_for_26_2() {
        use crate::packets::recipes::{HolderSet, SlotDisplay};
        let round = |d: &SlotDisplay| {
            let mut w = Writer::new();
            {
                let _down = ids::renumbering(ids(), Way::Down);
                d.write(&mut w);
            }
            let _up = ids::renumbering(ids(), Way::Up);
            SlotDisplay::read(&mut Reader::new(&w.data)).unwrap()
        };
        let tag = SlotDisplay::Tag(HolderSet::Tag("minecraft:planks".into()));
        assert_eq!(round(&tag), tag);
        // Items have no TagSlotDisplay form in 26.2: a composite of the items.
        let items = SlotDisplay::Tag(HolderSet::Items(vec![1035]));
        assert_eq!(
            round(&items),
            SlotDisplay::Composite(vec![SlotDisplay::Item(1035)])
        );
    }
}
