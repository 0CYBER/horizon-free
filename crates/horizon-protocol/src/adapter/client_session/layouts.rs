//! Version steps, registry remapping and payload rewrites for older clients.
use super::{
    Arc, CHEST_MENU, CLIENT_IDS, ClientIds, ClientSession, Codec, FALLING_BLOCK, Ids, JUKEBOX_MENU,
    JUKEBOX_SONG_EVENT, Ordering, Reader, Result, Sent, ServerVersion, State, Way, Writer,
    configuration, down_or_substitute, encode_down, entity_value, env_attributes, ids, layout_26_2,
    packet_ids, play, serializer, sound_source_down, state_down, step_1_20_6, step_1_21_1,
    step_1_21_3, step_1_21_4, step_1_21_5, step_1_21_6, step_1_21_8, step_1_21_10, step_1_21_11,
    step_26_1, step_26_3, strip_id, synced, text_down, world,
};

impl ClientSession {
    /// A packet in 26.2's layout (and the client's ids) brought down to the client's own release, a step at a
    /// time: `None` when that release has no such packet.
    pub(super) fn older_layout_down(
        &self,
        state: State,
        id: i32,
        mut payload: Vec<u8>,
    ) -> Result<Option<Vec<u8>>> {
        let v = self.version;
        let _client_ids = ClientIds(CLIENT_IDS.replace(v.ids()));
        // 26.4's login_finished ends with the connection options; no older release has them (it compresses
        // at setup_compression, and encrypts when its key arrives).
        if (state, id) == (State::Login, packet_ids::login::clientbound::LOGIN_FINISHED) {
            payload.pop();
        }
        // Every older client is through 26.3: the spawn info and the chunks' biomes first go back to its layout
        // (a login or respawn `layout_26_2` wrote is in 26.2's already).
        let spawn_info = !(v.at_most(ServerVersion::V26_2) && layout_26_2::enabled());
        // A 26.3 client's explode still arrives in 26.4's layout (`world`'s 26.2 conversion
        // is skipped for it in [`down`]); older clients' arrives from `world` in 26.2's.
        let explode = v == ServerVersion::V26_3;
        if v != ServerVersion::Current
            && let Some(next) = step_26_3::clientbound(
                state,
                id,
                &payload,
                spawn_info,
                self.biome_bits.load(Ordering::Acquire),
                explode,
            )?
        {
            payload = next;
        }
        // Here the explosion is in 26.3's or 26.2's layout, with no knockback: the centre, the radius and the
        // block count (32 bytes), then the flag. The older steps below keep what is put there.
        if (state, id) == (State::Play, packet_ids::play::clientbound::EXPLODE)
            && payload.get(32) == Some(&0)
            && let Some(push) = self.push.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            let mut w = Writer::new();
            w.bool(true);
            push.iter().for_each(|v| w.f64(*v));
            payload.splice(32..33, w.data);
        }
        // 1.21.2 reworked the recipe book (recipe displays, no ids a 1.21.1 client knows): a 1.21.1 client gets no
        // recipe book, so its update_recipes and place_ghost_recipe are not sent. Its recipe_book_add, _remove and
        // _settings have no 1.21.1 id at all (the id tables drop them).
        if v.at_most(ServerVersion::V1_21_1)
            && state == State::Play
            && matches!(
                id,
                packet_ids::play::clientbound::UPDATE_RECIPES
                    | packet_ids::play::clientbound::PLACE_GHOST_RECIPE
            )
        {
            return Ok(None);
        }
        // 1.21.1 reads a cooldown's item as a registry id, where 1.21.2 sends the group's identifier.
        if v.at_most(ServerVersion::V1_21_1)
            && (state, id) == (State::Play, packet_ids::play::clientbound::COOLDOWN)
        {
            match step_1_21_1::cooldown(v, &payload)? {
                Some(next) => payload = next,
                None => return Ok(None),
            }
        }
        // 1.21.11 has world clocks in no registry (26.1 synced them): its client is not sent that one.
        if v.at_most(ServerVersion::V1_21_11)
            && (state, id)
                == (
                    State::Configuration,
                    packet_ids::configuration::clientbound::REGISTRY_DATA,
                )
            && Reader::new(&payload).string(32767)? == "minecraft:world_clock"
        {
            return Ok(None);
        }
        // The pinned explode carries the radius right after the centre; 1.21.8 dropped it, so it is kept here for
        // 1.21.1's strength (written at the same place, after the centre).
        let explode_radius = (v.at_most(ServerVersion::V1_21_1)
            && (state, id) == (State::Play, packet_ids::play::clientbound::EXPLODE))
            .then(|| payload.get(24..28).map(|b| [b[0], b[1], b[2], b[3]]))
            .flatten();
        type Step = fn(State, i32, &[u8]) -> Result<Option<Vec<u8>>>;
        let steps: [(ServerVersion, Step); 4] = [
            (ServerVersion::V26_1, step_26_1::clientbound),
            (ServerVersion::V1_21_11, step_1_21_11::clientbound),
            (ServerVersion::V1_21_10, step_1_21_10::clientbound),
            (ServerVersion::V1_21_8, step_1_21_8::clientbound),
        ];
        for (to, step) in steps {
            if v.at_most(to)
                && let Some(next) = step(state, id, &payload)?
            {
                payload = next;
            }
        }
        // 1.21.8 is newer than 1.21.6: its packets are brought down after the steps above.
        if v.at_most(ServerVersion::V1_21_6) {
            // 1.21.5 and 1.21.6 have the saddle slot; 1.21.4 doesn't.
            match step_1_21_6::clientbound(state, id, &payload, !v.at_most(ServerVersion::V1_21_4))?
            {
                step_1_21_6::Out::Untouched => {}
                step_1_21_6::Out::Rewritten(p) => payload = p,
                step_1_21_6::Out::Dropped => return Ok(None),
            }
        }
        // 1.21.5 is older than 1.21.6 (and than every step above): its packets are brought down last.
        if v.at_most(ServerVersion::V1_21_5)
            && let Some(next) = step_1_21_5::clientbound(state, id, &payload)?
        {
            payload = next;
        }
        // 1.21.4 is older than 1.21.5 too: after its step, the last one.
        if v.at_most(ServerVersion::V1_21_4)
            && let Some(next) = step_1_21_4::clientbound(state, id, &payload)?
        {
            payload = next;
        }
        // 1.21.2 and 1.21.3 (one protocol): 1.21.4's two additions go.
        if v == ServerVersion::V1_21_3
            && let Some(next) = step_1_21_3::clientbound(state, id, &payload)?
        {
            payload = next;
        }
        // 1.21.1 is older than 1.21.2 and than 1.21.4: its packets are brought down after those, and before 1.20.6's.
        if v.at_most(ServerVersion::V1_21_1)
            && let Some(next) = step_1_21_1::clientbound(state, id, &payload)?
        {
            payload = next;
        }
        if let Some(radius) = explode_radius
            && let Some(strength) = payload.get_mut(24..28)
        {
            strength.copy_from_slice(&radius);
        }
        // 1.20.6 is the oldest release: its packets are brought down after every step above.
        if v.at_most(ServerVersion::V1_20_6)
            && let Some(ids) = v.ids()
            && let Some(next) = step_1_20_6::clientbound(state, id, &payload, ids)?
        {
            payload = next;
        }
        Ok(Some(payload))
    }

    /// A packet an older client sent (already under its pinned id) in 26.2's layout, oldest step first:
    /// `None` drops it.
    pub(super) fn older_layout_up(
        &self,
        state: State,
        pinned: i32,
        mut payload: Vec<u8>,
    ) -> Result<Option<(i32, Vec<u8>)>> {
        use packet_ids::play::serverbound as sb;
        let v = self.version;
        // 1.21.2 named recipes by a display id; a 1.21.1 client sends the recipe's key (a string) in place_recipe
        // and recipe_book_seen_recipe, which the pinned readers take for a VarInt. It gets no recipe book (see
        // `older_layout_down`), so these are not passed on.
        if v.at_most(ServerVersion::V1_21_1)
            && state == State::Play
            && matches!(pinned, sb::PLACE_RECIPE | sb::RECIPE_BOOK_SEEN_RECIPE)
        {
            return Ok(None);
        }
        // A <=1.20.2 client's set_jigsaw_block ends after its fifth string: the selection and
        // placement priorities pinned sends after it did not exist yet and take their defaults.
        if v.at_most(ServerVersion::V1_20_2)
            && state == State::Play
            && pinned == sb::SET_JIGSAW_BLOCK
        {
            let mut r = Reader::new(&payload);
            r.i64()?;
            for _ in 0..5 {
                r.string(32767)?;
            }
            if r.remaining() != 0 {
                return Err(crate::Error::new("trailing legacy set_jigsaw_block bytes"));
            }
            payload.push(0);
            payload.push(0);
        }
        // A <=1.20.2 client's resource-pack answer is its action alone, with no pack UUID (the
        // legacy single-pack slot): the pinned packet wants the legacy pack id (0, the id the
        // push that reached it was given) before the action.
        if v.at_most(ServerVersion::V1_20_2)
            && ((state == State::Configuration
                && pinned == packet_ids::configuration::serverbound::RESOURCE_PACK)
                || (state == State::Play && pinned == sb::RESOURCE_PACK))
        {
            let mut r = Reader::new(&payload);
            let action = r.varint()?;
            if r.remaining() != 0 || !(0..=3).contains(&action) {
                return Err(crate::Error::new("invalid legacy resource-pack response"));
            }
            let mut w = Writer::new();
            w.uuid(0);
            w.varint(action);
            payload = w.data;
        }
        // A <=1.20.3 client's container_button_click carries its container and button ids as
        // signed bytes (the mirror of `translate::v1_20_3::container_button`): widen both.
        if v.at_most(ServerVersion::V1_20_3)
            && state == State::Play
            && pinned == sb::CONTAINER_BUTTON_CLICK
        {
            let mut r = Reader::new(&payload);
            let container = r.i8()?;
            let button = r.i8()?;
            if r.remaining() != 0 {
                return Err(crate::Error::new(
                    "trailing legacy container_button_click bytes",
                ));
            }
            let mut w = Writer::new();
            w.varint(i32::from(container));
            w.varint(i32::from(button));
            payload = w.data;
        }
        // 1.20.6 is the oldest release: its use_item is read first, with the client's last rotation.
        if v.at_most(ServerVersion::V1_20_6) {
            let (yaw, pitch) = {
                let place = self.place.lock().unwrap();
                (place.yaw, place.pitch)
            };
            if let Some(next) = step_1_20_6::serverbound(state, pinned, &payload, (yaw, pitch))? {
                payload = next;
            }
        }
        // 1.21.1 is older than 1.21.2 and 1.21.4: its movement and steering are read before theirs (step_1_21_1).
        if v.at_most(ServerVersion::V1_21_1)
            && let Some(p) = step_1_21_1::serverbound(state, pinned, &payload)?
        {
            payload = p;
        }
        // 1.21.4 is the oldest step: its packets are read before 1.21.5's.
        if v.at_most(ServerVersion::V1_21_4) {
            match step_1_21_4::serverbound(state, pinned, &payload, v.ids())? {
                step_1_21_4::Out::Untouched => {}
                step_1_21_4::Out::Rewritten(p) => payload = p,
            }
        }
        // 1.21.5 is the next oldest: its packets are read before 1.21.6's.
        if v.at_most(ServerVersion::V1_21_5) {
            match step_1_21_5::serverbound(state, pinned, &payload)? {
                step_1_21_5::Out::Untouched => {}
                step_1_21_5::Out::Rewritten(p) => payload = p,
                step_1_21_5::Out::Dropped => return Ok(None),
            }
        }
        // 1.21.6 is the oldest of these: its packets are read first.
        if v.at_most(ServerVersion::V1_21_6) {
            match step_1_21_6::serverbound(state, pinned, &payload)? {
                step_1_21_6::Out::Untouched => {}
                step_1_21_6::Out::Rewritten(p) => payload = p,
                step_1_21_6::Out::Dropped => return Ok(None),
            }
        }
        // 1.21.4 added move_vehicle's on_ground byte last; through 1.21.3 the client sends the position and the two
        // angles only. The pinned layout wants the byte, set as the boats' own moves are sent (on the ground).
        if v.at_most(ServerVersion::V1_21_3) && (state, pinned) == (State::Play, sb::MOVE_VEHICLE) {
            payload.push(1);
        }
        if v.at_most(ServerVersion::V1_21_11) && (state, pinned) == (State::Play, sb::INTERACT) {
            let mut r = Reader::new(&payload);
            let _entity = r.varint()?;
            return Ok(match r.varint()? {
                // INTERACT follows each INTERACT_AT; 26.3's interact is the latter alone.
                0 => None,
                1 => Some((sb::ATTACK, step_1_21_11::attack(&payload)?)),
                _ => {
                    let p = step_1_21_11::serverbound(state, pinned, &payload)?;
                    Some((pinned, p.unwrap_or(payload)))
                }
            });
        }
        if v.at_most(ServerVersion::V26_1) {
            // Locked only when a packet names an entity (spectate), not for every packet.
            let entity_of = |uuid: u128| {
                self.entities
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(_, (_, u))| *u == uuid)
                    .map(|(&id, _)| id)
            };
            match step_26_1::serverbound(state, pinned, &payload, entity_of)? {
                step_26_1::Out::Untouched => {}
                step_26_1::Out::Rewritten(p) => return Ok(Some((pinned, p))),
                step_26_1::Out::Dropped => return Ok(None),
            }
        }
        Ok(Some((pinned, payload)))
    }
}

/// The serverbound `sign_update` of a client through 26.2 (position, the side as a boolean, the four lines) in
/// 26.3's order (position, the four lines, the side as a VarInt): the mirror of translate's `sign_update`.
pub(super) fn sign_update_up(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let pos = r.i64()?;
    let front = r.bool()?;
    let mut w = Writer::new();
    w.i64(pos);
    for _ in 0..4 {
        w.string(&r.string(384)?);
    }
    // 26.3's decoder refuses trailing bytes, so an older client's packet must not reach it with any.
    if r.remaining() != 0 {
        return Err(crate::Error::new(
            "sign_update with bytes after its four lines",
        ));
    }
    w.varint(i32::from(front));
    Ok(w.data)
}

/// A pinned packet for a client through 26.2: the packets whose layout changed in 26.3 written in 26.2's
/// ([`layout_26_2`], when enabled), the others renumbered by [`down`].
pub(super) fn layout_then_ids(
    version: ServerVersion,
    ids: &'static Ids,
    state: State,
    id: i32,
    payload: &[u8],
    biome_bits: u8,
) -> Result<Sent> {
    if state == State::Play
        && id == packet_ids::play::clientbound::COMMANDS
        && version.at_most(ServerVersion::V26_3)
    {
        let absent = |registry: &str| synced::absent_command_registry(version, registry);
        return Ok(Sent::Rewritten(layout_26_2::commands(
            ids, absent, payload,
        )?));
    }
    // update_recipes carries item ids in its property sets and stonecutter recipes (1.21.2 and later).
    if state == State::Play
        && id == packet_ids::play::clientbound::UPDATE_RECIPES
        && version.at_most(ServerVersion::V26_3)
        && !version.at_most(ServerVersion::V1_21_1)
    {
        return Ok(Sent::Rewritten(update_recipes(ids, payload)?));
    }
    // Statistics name blocks, items and entity types by id; clients through 26.2 get theirs below.
    if state == State::Play
        && id == packet_ids::play::clientbound::AWARD_STATS
        && version == ServerVersion::V26_3
    {
        return Ok(Sent::Rewritten(layout_26_2::award_stats(ids, payload)?));
    }
    // An advancement's icon is an item id in the client's numbering, whatever `enabled` says.
    if state == State::Play
        && id == packet_ids::play::clientbound::UPDATE_ADVANCEMENTS
        && version.at_most(ServerVersion::V26_2)
    {
        return Ok(Sent::Rewritten(layout_26_2::advancements(ids, payload)?));
    }
    if version.at_most(ServerVersion::V26_2) && layout_26_2::enabled() {
        match layout_26_2::clientbound(ids, state, id, payload)? {
            layout_26_2::Out::Untouched => {}
            layout_26_2::Out::Rewritten(p) => return Ok(Sent::Rewritten(p)),
            layout_26_2::Out::Dropped => return Ok(Sent::Dropped),
        }
    }
    down(version, ids, state, id, payload, biome_bits)
}

fn registry_entry_text_down(version: ServerVersion, payload: &[u8]) -> Result<Vec<u8>> {
    use horizon_core::nbt::{JavaString, Tag};
    if !version
        .ids()
        .is_some_and(|ids| ids.quirks.components_before_1_21_5)
    {
        return Ok(payload.to_vec());
    }
    let mut data = configuration::RegistryData::read(&mut Reader::new(payload))?;
    let keys: &[&str] = match data.registry.as_str() {
        "minecraft:enchantment"
        | "minecraft:trim_material"
        | "minecraft:trim_pattern"
        | "minecraft:instrument"
        | "minecraft:jukebox_song" => &["description"],
        "minecraft:painting_variant" => &["title", "author"],
        _ => &[],
    };
    for entry in &mut data.entries {
        let Some(Tag::Compound(compound)) = &mut entry.data else {
            continue;
        };
        for key in keys {
            if let Some(value) = compound.get_mut(&JavaString::from(*key)) {
                text_down::component_down(value);
            }
        }
        if data.registry == "minecraft:chat_type" {
            for side in ["chat", "narration"] {
                if let Some(Tag::Compound(decoration)) = compound.get_mut(&JavaString::from(side))
                    && let Some(style) = decoration.get_mut(&JavaString::from("style"))
                {
                    text_down::component_down(style);
                }
            }
        }
    }
    let mut w = Writer::new();
    configuration::RegistryData::write(&data, &mut w);
    Ok(w.data)
}

impl ClientSession {
    /// The client's own core pack offered, the registries its release lacks left out, its registries without
    /// the entries it lacks, and the ids into those renumbered (synced.rs, #15138). Environment attributes
    /// are translated even for releases without a core pack. `None`: the pinned payload goes on as it is;
    /// empty: nothing is sent.
    pub(super) fn synced_down(
        &self,
        state: State,
        id: i32,
        payload: &[u8],
    ) -> Result<Option<Vec<u8>>> {
        use packet_ids::{configuration::clientbound as cfg, play::clientbound as cb};
        let maps = || {
            self.synced
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        Ok(match (state, id) {
            (State::Configuration, cfg::REGISTRY_DATA)
                if synced::absent_registry(self.version, payload)? =>
            {
                // Not sent; a registry the client has built in is still renumbered by what the server names.
                if let Some((registry, m)) = synced::built_in(self.version, payload)? {
                    let mut guard = self.synced.lock().unwrap_or_else(|e| e.into_inner());
                    Arc::make_mut(&mut guard).insert(registry, m);
                }
                return Ok(Some(Vec::new()));
            }
            (State::Configuration, cfg::SELECT_KNOWN_PACKS)
                if synced::own_core_pack(self.version) =>
            {
                Some(synced::core_pack_down(self.version, payload)?)
            }
            (State::Configuration, cfg::REGISTRY_DATA) => {
                // A data pack's environment attributes in what the client's release reads (26.3's `append`).
                let attributed = env_attributes::registry_data(self.version, payload)?;
                let payload = attributed.as_deref().unwrap_or(payload);
                let renumbered = synced::registry_data(self.version, payload)?;
                let mut guard = self.synced.lock().unwrap_or_else(|e| e.into_inner());
                let out = match renumbered {
                    Some((p, registry, m)) => {
                        Arc::make_mut(&mut guard).insert(registry, m);
                        p
                    }
                    // Nothing removed this time (sent again in a later configuration): the client numbers it
                    // as the server does, and a map from before is dropped.
                    None => {
                        if !guard.is_empty() {
                            let registry = Reader::new(payload).string(32767)?;
                            if guard.contains_key(&registry) {
                                Arc::make_mut(&mut guard).remove(&registry);
                            }
                        }
                        match attributed {
                            Some(a) => a,
                            None => payload.to_vec(),
                        }
                    }
                };
                Some(registry_entry_text_down(self.version, &out)?)
            }
            (State::Configuration, cfg::UPDATE_TAGS) => {
                let mut p = configuration::Clientbound::decode(id, payload)?;
                if let configuration::Clientbound::UpdateTags(t) = &mut p {
                    synced::tags(self.version, &maps(), &mut t.registries);
                }
                Some(strip_id(p.encode()))
            }
            (State::Play, cb::UPDATE_TAGS) => {
                let mut p = play::Clientbound::decode(id, payload)?;
                if let play::Clientbound::UpdateTags(t) = &mut p {
                    synced::tags(self.version, &maps(), &mut t.registries);
                }
                Some(strip_id(p.encode()))
            }
            (State::Play, cb::LEVEL_CHUNK_WITH_LIGHT) => {
                match (maps().get(synced::BIOMES), self.version.ids()) {
                    (Some(m), Some(ids)) => {
                        Some(synced::level_chunk(m, ids.state_bits().1, payload)?)
                    }
                    _ => None,
                }
            }
            (State::Play, cb::CHUNKS_BIOMES) => match maps().get(synced::BIOMES) {
                Some(m) => Some(synced::chunks_biomes(m, payload)?),
                None => None,
            },
            (State::Play, cb::DAMAGE_EVENT) => match maps().get(synced::DAMAGE_TYPE) {
                Some(m) => Some(synced::damage_event(m, payload)?),
                None => None,
            },
            _ => None,
        })
    }
}

/// The pinned update_recipes in the item ids of an older client (1.21.2 to 26.3 lay it out alike): the items
/// of each recipe property set (an item the client lacks is left out, a stand-in would be a wrong answer to
/// "may this go in the slot"), and each stonecutter recipe's input and result display. A recipe whose input
/// has no item left is not sent; one whose result the client has nothing to show for stays, in place, with an
/// empty result.
fn update_recipes(ids: &'static Ids, payload: &[u8]) -> Result<Vec<u8>> {
    use crate::packets::recipes::{HolderSet, SlotDisplay};
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    let sets = r.count(r.remaining())?;
    w.varint(sets as i32);
    for _ in 0..sets {
        w.string(&r.string(32767)?);
        let n = r.count(r.remaining())?;
        let mut items = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            items.extend(ids.item.down(r.varint()?));
        }
        w.varint(items.len() as i32);
        items.iter().for_each(|&id| w.varint(id));
    }
    let n = r.count(r.remaining())?;
    let mut kept = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        let mut input = HolderSet::read(&mut r)?;
        let result = SlotDisplay::read(&mut r)?;
        if let HolderSet::Items(items) = &mut input {
            items.retain(|&id| ids.item.down(id).is_some());
            // Not sent: the client refuses an ingredient with no item (`Ingredients can't be empty`) and drops
            // the connection. The positions stay aligned: the menu's button index counts the entries that
            // accept the stack in the slot (`StonecutterMenu.recipesForInput`, `SingleInputSet.selectByInput`),
            // and an entry none of whose input items the client has accepts no stack it can hold.
            if items.is_empty() {
                continue;
            }
        }
        // The entry keeps its place (the server picks by position); a recipe whose result
        // the client has nothing to show for stays, with an empty result.
        let has = |id| down_or_substitute(ids.item, ids.substitutes.item, id).is_some();
        let mut result = result;
        if result.lacks_item(&has) {
            result = SlotDisplay::Empty;
        } else {
            result.retain_available(&has);
        }
        kept.push((input, result));
    }
    w.varint(kept.len() as i32);
    {
        // The input's items are already the ones the client has; the display takes stand-ins.
        let _down = ids::renumbering(ids, Way::Down);
        for (input, result) in &kept {
            input.write(&mut w);
            result.write(&mut w);
        }
    }
    Ok(w.data)
}

/// Before 26.4 the fluid registry also had `flowing_water` (1) and `flowing_lava` (3) right before `water` (2)
/// and `lava` (4), and vanilla's `#water` and `#lava` named both forms. 26.4 has one entry per fluid, so a
/// tag naming water or lava names its flowing form too for the older client, whose fluid checks read the tag.
fn with_flowing_fluid(id: i32) -> impl Iterator<Item = i32> {
    matches!(id, 2 | 4)
        .then(|| id - 1)
        .into_iter()
        .chain(std::iter::once(id))
}

/// The registry ids in a pinned clientbound packet, renumbered for the older client.
pub(super) fn down(
    version: ServerVersion,
    ids: &'static Ids,
    state: State,
    id: i32,
    payload: &[u8],
    biome_bits: u8,
) -> Result<Sent> {
    use packet_ids::play::clientbound as cb;
    let tags = |registries: &mut [configuration::RegistryTags]| {
        for registry in registries {
            let remap = ids.by_registry(&registry.registry);
            let fluid = registry.registry == "minecraft:fluid";
            for tag in &mut registry.tags {
                let down = tag.ids.iter().filter_map(|&id| remap.down(id));
                tag.ids = if fluid {
                    down.flat_map(with_flowing_fluid).collect()
                } else {
                    down.collect()
                };
            }
        }
    };
    if (state, id)
        == (
            State::Configuration,
            packet_ids::configuration::clientbound::UPDATE_TAGS,
        )
    {
        let mut p = configuration::Clientbound::decode(id, payload)?;
        if let configuration::Clientbound::UpdateTags(t) = &mut p {
            tags(&mut t.registries);
        }
        return Ok(Sent::Rewritten(strip_id(p.encode())));
    }
    if state != State::Play {
        return Ok(Sent::AsIs);
    }
    // Packets whose layout 26.2 has differently (world.rs), and the few a 26.3 client reads in its own. A
    // 26.3 client's explode is 26.4's still here: step_26_3 puts it in 26.3's layout.
    let world = if version == ServerVersion::V26_3 {
        world::down_for_26_3(ids, id, payload, biome_bits)?
    } else {
        world::down(ids, id, payload, biome_bits)?
    };
    if let Some(sent) = world {
        return Ok(sent);
    }
    match id {
        // Only 26.3's get here (its layout is 26.4's): the icon carries item and data component ids.
        cb::UPDATE_ADVANCEMENTS
        | cb::UPDATE_TAGS
        | cb::ADD_ENTITY
        | cb::BLOCK_ENTITY_DATA
        | cb::BLOCK_UPDATE
        | cb::ADD_TRANSIENT_BLOCK
        | cb::SECTION_BLOCKS_UPDATE
        | cb::LEVEL_EVENT
        | cb::BLOCK_EVENT
        | cb::UPDATE_ATTRIBUTES
        | cb::UPDATE_MOB_EFFECT
        | cb::REMOVE_MOB_EFFECT
        | cb::SOUND
        | cb::SOUND_ENTITY
        | cb::STOP_SOUND
        | cb::SET_ENTITY_DATA
        | cb::CONTAINER_SET_CONTENT
        | cb::CONTAINER_SET_SLOT
        | cb::SET_CURSOR_ITEM
        | cb::SET_PLAYER_INVENTORY
        | cb::SET_EQUIPMENT
        | cb::MERCHANT_OFFERS
        | cb::RECIPE_BOOK_ADD
        | cb::PLACE_GHOST_RECIPE
        | cb::OPEN_SCREEN => {}
        _ => return Ok(Sent::AsIs),
    }
    let mut p = play::Clientbound::decode(id, payload)?;
    if let play::Clientbound::UpdateTags(t) = &mut p {
        tags(&mut t.registries);
    }
    Ok(match renumber(version, ids, &mut p) {
        Some(()) => Sent::Rewritten(encode_down(ids, &p)),
        None => Sent::Dropped,
    })
}

/// The plain registry ids in a decoded play packet, renumbered for the older client: `None` when it names
/// something the client has nothing to show for.
fn renumber(version: ServerVersion, ids: &Ids, p: &mut play::Clientbound) -> Option<()> {
    let sound = |sound: &mut (i32, Option<(String, Option<f32>)>)| match sound.1 {
        // An inline sound is named, not numbered.
        Some(_) => Some(()),
        None => {
            sound.0 = down_or_substitute(ids.sound_event, ids.substitutes.sound_event, sound.0)?;
            Some(())
        }
    };
    match p {
        play::Clientbound::AddEntity(e) => {
            if e.kind == FALLING_BLOCK {
                e.data = state_down(ids, e.data);
            }
            e.kind = down_or_substitute(ids.entity_type, ids.substitutes.entity_type, e.kind)?;
            Some(())
        }
        play::Clientbound::BlockEntityData(b) => {
            world::pot_sherds_down(ids, &mut b.tag);
            b.kind = ids.block_entity_type.down(b.kind)?;
            Some(())
        }
        play::Clientbound::BlockUpdate(b) => {
            b.state = state_down(ids, b.state);
            Some(())
        }
        play::Clientbound::AddTransientBlock(b) => {
            b.state = state_down(ids, b.state);
            Some(())
        }
        play::Clientbound::UpdateAdvancements(_) => Some(()),
        // The jukebox menu of 26.4 is a chest's with a data slot: the client opens that chest. Another
        // menu the client lacks has nothing to open: the screen is not sent.
        play::Clientbound::OpenScreen(s) => {
            let menu = ids.menu.down(s.menu);
            s.menu = match menu {
                None if s.menu == JUKEBOX_MENU => ids.menu.down(CHEST_MENU)?,
                menu => menu?,
            };
            Some(())
        }
        play::Clientbound::SectionBlocksUpdate(s) => {
            for change in &mut s.changes {
                let state = state_down(ids, (*change >> 12) as i32);
                *change = i64::from(state) << 12 | (*change & 0xfff);
            }
            Some(())
        }
        // LevelEvent.PARTICLES_DESTROY_BLOCK and the brush's BLOCK_FINISHED_BRUSHING carry a state.
        play::Clientbound::LevelEvent(e) if matches!(e.kind, 2001 | 3008) => {
            e.data = state_down(ids, e.data);
            Some(())
        }
        // LevelEvent.SOUND_PLAY_JUKEBOX_SONG: the song's registry id (1.20.6: its record item's).
        play::Clientbound::LevelEvent(e) if e.kind == JUKEBOX_SONG_EVENT => {
            e.data = ids::synced_down_or_first(synced::JUKEBOX_SONG, e.data);
            Some(())
        }
        play::Clientbound::BlockEvent(e) => {
            e.block = down_or_substitute(ids.block, ids.substitutes.block, e.block)?;
            Some(())
        }
        // An effect the client lacks (added after its release) is not sent.
        play::Clientbound::UpdateMobEffect(e) => {
            e.effect = ids.mob_effect.down(e.effect)?;
            Some(())
        }
        play::Clientbound::RemoveMobEffect(e) => {
            e.effect = ids.mob_effect.down(e.effect)?;
            Some(())
        }
        play::Clientbound::UpdateAttributes(a) => {
            a.values.retain_mut(|v| {
                ids.attribute
                    .down(v.attribute)
                    .map(|a| v.attribute = a)
                    .is_some()
            });
            Some(())
        }
        play::Clientbound::Sound(s) => {
            s.source = sound_source_down(ids, s.source);
            sound(&mut s.sound)
        }
        play::Clientbound::SoundEntity(s) => {
            s.source = sound_source_down(ids, s.source);
            sound(&mut s.sound)
        }
        play::Clientbound::StopSound(s) => {
            s.source = s.source.map(|source| sound_source_down(ids, source));
            Some(())
        }
        play::Clientbound::SetEntityData(d) => {
            // Even when the cushion was never spawned, its metadata can still arrive.
            // Clients before 26.3 disconnect on the unknown DYE_COLOR serializer (43).
            let dye_colour = !version.at_most(ServerVersion::V26_2);
            d.values.retain_mut(|(_, kind, value)| {
                (*kind != serializer::DYE_COLOR || dye_colour) && entity_value(ids, *kind, value)
            });
            Some(())
        }
        // A recipe showing an item the client lacks (and has no stand-in for) is left out: written, it would
        // be an empty stack or an id -1, which the client refuses.
        play::Clientbound::RecipeBookAdd(a) => {
            let has = |id| down_or_substitute(ids.item, ids.substitutes.item, id).is_some();
            // The "craftable" filter's ingredients are written without the items the client lacks: one left with
            // no item is an empty ingredient, which 1.21.2 and 1.21.3 refuse (they crash drawing the book).
            use crate::packets::recipes::HolderSet;
            let empty = |set: &HolderSet| match set {
                HolderSet::Items(items) => {
                    !items.is_empty() && !items.iter().any(|&id| ids.item.down(id).is_some())
                }
                HolderSet::Tag(_) => false,
            };
            a.entries.retain(|e| {
                !e.display.lacks_item(&has) && !e.requirements.iter().flatten().any(empty)
            });
            // An ingredient names the items the client has as they are: a stand-in (written by the shared
            // `HolderSet::write`) would count an item the server's recipe does not take.
            for set in a
                .entries
                .iter_mut()
                .flat_map(|e| e.requirements.iter_mut().flatten())
            {
                if let HolderSet::Items(items) = set {
                    items.retain(|&id| ids.item.down(id).is_some());
                }
            }
            a.entries
                .iter_mut()
                .for_each(|e| e.display.retain_available(&has));
            (a.replace || !a.entries.is_empty()).then_some(())
        }
        play::Clientbound::PlaceGhostRecipe(g) => {
            let has = |id| down_or_substitute(ids.item, ids.substitutes.item, id).is_some();
            (!g.display.lacks_item(&has)).then(|| g.display.retain_available(&has))
        }
        // Item stacks and recipe displays: their writers renumber items and components (encode_down).
        _ => Some(()),
    }
}
