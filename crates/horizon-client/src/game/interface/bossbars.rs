//! `/bossbar` (BossBarCommands) and drawing the custom boss bars.
use super::{
    Dim, Game,
    commands::{R, Target, err},
};
use horizon_client::{
    boss_overlay,
    bossbar::{self, BossBars},
    command::{Arg, Context},
    lan::guest::{SentBossBar, SentBossBarScope},
    mobs::Species,
    save,
    scoreboard::{self as sb, Comp, canonical_component, json_to_tag},
    scoreboard_cmd::format_list,
    text::Text,
};
use horizon_core::{identifier::Identifier, java_hash_map::JavaHashMap, nbt::Tag};
use horizon_protocol::packets::play::{self, BossAction, Clientbound as C};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct BossState {
    pub bars: BossBars,
    /// CustomBossEvents' default HashMap order, used only by the list reply.
    listing: JavaHashMap<Identifier, usize>,
    loaded: bool,
    /// What the local viewer was last sent, so a change becomes one packet.
    /// Remote guests store their own sent boss bars on `Guest::sent_boss_bars`
    /// so client HUD state follows them across region transitions.
    sent: HashMap<u128, HashMap<u128, SentBossBar>>,
    /// The last custom name of the fight dragon.
    dragon_name: Option<Tag>,
}

impl BossState {
    /// Clears transient per-region and per-viewer boss-bar state when a region
    /// game is returned to the spare pool. Custom `bars` stay in sync with
    /// `regions.scores`.
    pub(super) fn clear_transient(&mut self) {
        self.sent.clear();
        self.dragon_name = None;
    }

    #[cfg(test)]
    pub(super) fn has_transient_state(&self) -> bool {
        !self.sent.is_empty() || self.dragon_name.is_some()
    }

    #[cfg(test)]
    pub(super) fn set_test_transient_state(&mut self) {
        self.sent.entry(1).or_default().insert(
            2,
            SentBossBar {
                id: 2,
                name: translate_tag("entity.minecraft.ender_dragon"),
                progress: 1.0,
                color: 0,
                overlay: 0,
                darken: false,
                music: true,
                fog: true,
                scope: SentBossBarScope::Level(Dim::End.id().to_owned()),
            },
        );
        self.dragon_name = Some(translate_tag("entity.minecraft.ender_dragon"));
    }

    pub(super) fn add_bar(&mut self, id: &str, name: Comp) -> bool {
        if !self.bars.add(id, name) {
            return false;
        }
        if let Ok(key) = Identifier::parse(id) {
            self.listing.put(key, self.bars.bars.len() - 1);
        }
        true
    }

    pub(super) fn remove_bar(&mut self, id: &str) {
        self.bars.remove(id);
        if let Ok(key) = Identifier::parse(id) {
            self.listing.remove(&key);
        }
        // Vec removal shifts indices. Replacing existing map values keeps
        // its table and bucket chains intact, unlike reconstructing the map.
        for (index, bar) in self.bars.bars.iter().enumerate() {
            if let Ok(key) = Identifier::parse(&bar.id) {
                self.listing.put(key, index);
            }
        }
    }

    fn rebuild_listing(&mut self) {
        self.listing = JavaHashMap::default();
        for (index, bar) in self.bars.bars.iter().enumerate() {
            if let Ok(key) = Identifier::parse(&bar.id) {
                self.listing.put(key, index);
            }
        }
    }

    pub(super) fn listed_bars(&self) -> Vec<&bossbar::BossBar> {
        let mut bars: Vec<_> = self
            .listing
            .entries()
            .filter_map(|(_, index)| self.bars.bars.get(*index))
            .collect();
        // The existing permissive loader can retain invalid legacy IDs.
        // Preserve those entries rather than dropping them from the reply.
        if bars.len() != self.bars.bars.len() {
            for bar in &self.bars.bars {
                if !bars.iter().any(|listed| listed.id == bar.id) {
                    bars.push(bar);
                }
            }
        }
        bars
    }
}

fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}

impl Game<'_> {
    pub(super) fn bossbar_path(&self) -> std::path::PathBuf {
        self.world_root
            .join("data/minecraft/custom_boss_events.dat")
    }
    pub(super) fn load_bossbars(&mut self) {
        if self.bosses.loaded || self.remote.is_some() {
            return;
        }
        self.bosses.loaded = true;
        if let Some(root) = save::read_saved_dat(&self.bossbar_path())
            && let Some(data) = root.get("data")
        {
            self.bosses.bars = BossBars::unpack(data);
        }
        self.bosses.rebuild_listing();
        self.ui.registries.bossbars = self.bosses.bars.ids();
    }
    /// The custom bars a region reads: the global tick's (global_scores.rs). Never read from disk afterwards.
    pub(super) fn adopt_shared_bars(&mut self, bars: &BossBars) {
        self.bosses.loaded = true;
        if self.bosses.bars != *bars {
            self.bosses.bars.clone_from(bars);
            self.bosses.rebuild_listing();
            self.ui.registries.bossbars = self.bosses.bars.ids();
        }
    }
    /// The bars changed by another game's changes ([`BossBars::apply`]): the list reply and the names commands
    /// complete follow.
    pub(super) fn bars_changed_elsewhere(&mut self) {
        self.bosses.rebuild_listing();
        self.ui.registries.bossbars = self.bosses.bars.ids();
    }
    pub(super) fn save_bossbars(&self) {
        if !self.bosses.loaded || self.remote.is_some() {
            return;
        }
        if self.bosses.bars.bars.is_empty() && !self.bossbar_path().exists() {
            return;
        }
        if let Err(e) = save::write_dat(
            &self.bossbar_path(),
            Tag::compound([
                ("data", self.bosses.bars.pack()),
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
            ]),
        ) {
            log::warn!("boss bars were not written: {e}");
        }
    }
    pub(in crate::game) fn bossbar_exists(&self, id: &str) -> bool {
        self.bosses.bars.get(id).is_some()
    }
    /// `CustomBossEvent.setValue` / `setMax`, as `execute store ... bossbar
    /// <id> value|max` calls them: the integer is stored as given and only
    /// the progress is clamped.
    pub(in crate::game) fn set_bossbar_value(&mut self, id: &str, value: bool, v: i32) {
        if let Some(b) = self.bosses.bars.get_mut(id) {
            // CustomBossEvent.setValue/setMax store the number verbatim and
            // clamp only the progress derived from it.
            if value {
                b.value = v;
            } else {
                b.max = v;
            }
        }
        self.publish_boss_bars();
    }
    fn bar_id(ctx: &Context) -> String {
        match ctx.get("id") {
            Some(Arg::Resource(id)) => id.clone(),
            _ => String::new(),
        }
    }
    fn bar_checked(&self, ctx: &Context) -> R<String> {
        let id = Self::bar_id(ctx);
        if self.bosses.bars.get(&id).is_none() {
            return Err(err("commands.bossbar.unknown", &[&id]));
        }
        Ok(id)
    }
    pub(super) fn cmd_bossbar(&mut self, id: &str, ctx: &Context) -> R<i32> {
        self.load_bossbars();
        let result = self.bossbar_command(id, ctx);
        self.bossbars_changed();
        result
    }
    /// The bars changed: refresh the command suggestions and tell the viewers.
    pub(super) fn bossbars_changed(&mut self) {
        self.ui.registries.bossbars = self.bosses.bars.ids();
        self.publish_boss_bars();
    }
    /// `CustomBossEvents.create`: a new bar with a UUID drawn from the level's
    /// random. None if the id is taken.
    pub(super) fn add_custom_bossbar(&mut self, id: &str, name: Comp) -> Option<u128> {
        if !self.bosses.add_bar(id, name) {
            return None;
        }
        let uuid = horizon_client::lan::playerdata::ints_uuid(horizon_client::save::insecure_uuid(
            &mut self.world.random,
        ));
        self.bosses.bars.get_mut(id)?.uuid = uuid;
        Some(uuid)
    }
    fn bossbar_command(&mut self, id: &str, ctx: &Context) -> R<i32> {
        match id {
            "bossbar.add" => {
                let bar = Self::bar_id(ctx);
                if self.bosses.bars.get(&bar).is_some() {
                    return Err(err("commands.bossbar.create.failed", &[&bar]));
                }
                let name = self.component_json(ctx, "name")?;
                self.add_custom_bossbar(&bar, name);
                let shown = self
                    .bosses
                    .bars
                    .get(&bar)
                    .map(|b| b.display_name())
                    .unwrap_or_default();
                self.feedback(Text::translate("commands.bossbar.create.success", &[shown]));
                return Ok(self.bosses.bars.bars.len() as i32);
            }
            "bossbar.list" => {
                let names: Vec<Text> = self
                    .bosses
                    .listed_bars()
                    .into_iter()
                    .map(horizon_client::bossbar::BossBar::display_name)
                    .collect();
                let n = names.len();
                if n == 0 {
                    self.feedback(Text::translate("commands.bossbar.list.bars.none", &[]));
                } else {
                    self.feedback(Text::translate(
                        "commands.bossbar.list.bars.some",
                        &[num(n), format_list(names)],
                    ));
                }
                return Ok(n as i32);
            }
            _ => {}
        }
        let bar = self.bar_checked(ctx)?;
        let shown = |g: &Self| {
            g.bosses
                .bars
                .get(&bar)
                .map(|b| b.display_name())
                .unwrap_or_default()
        };
        let last = ctx.literals.last().cloned().unwrap_or_default();
        match id {
            "bossbar.remove" => {
                let s = shown(self);
                self.bosses.remove_bar(&bar);
                self.feedback(Text::translate("commands.bossbar.remove.success", &[s]));
                Ok(self.bosses.bars.bars.len() as i32)
            }
            "bossbar.get" => {
                let b = self.bosses.bars.get(&bar).cloned().unwrap_or_else(|| {
                    horizon_client::bossbar::BossBar::new(&bar, sb::literal(&bar))
                });
                let s = b.display_name();
                Ok(match last.as_str() {
                    "value" => {
                        self.feedback(Text::translate(
                            "commands.bossbar.get.value",
                            &[s, num(b.value)],
                        ));
                        b.value
                    }
                    "max" => {
                        self.feedback(Text::translate(
                            "commands.bossbar.get.max",
                            &[s, num(b.max)],
                        ));
                        b.max
                    }
                    "visible" => {
                        let key = if b.visible {
                            "commands.bossbar.get.visible.visible"
                        } else {
                            "commands.bossbar.get.visible.hidden"
                        };
                        self.feedback(Text::translate(key, &[s]));
                        i32::from(b.visible)
                    }
                    _ => {
                        let names = self.bossbar_player_names(&b.players);
                        let n = names.len();
                        if n == 0 {
                            self.feedback(Text::translate(
                                "commands.bossbar.get.players.none",
                                &[s],
                            ));
                        } else {
                            self.feedback(Text::translate(
                                "commands.bossbar.get.players.some",
                                &[s, num(n), format_list(names)],
                            ));
                        }
                        n as i32
                    }
                })
            }
            _ => self.bossbar_set(id, ctx, &bar, &last),
        }
    }
    fn bossbar_set(&mut self, id: &str, ctx: &Context, bar: &str, last: &str) -> R<i32> {
        let shown = |g: &Self| {
            g.bosses
                .bars
                .get(bar)
                .map(|b| b.display_name())
                .unwrap_or_default()
        };
        let int = |name: &str| match ctx.get(name) {
            Some(Arg::Int(v)) => *v,
            _ => 0,
        };
        match id {
            "bossbar.set.name" => {
                let name = self.component_json(ctx, "name")?;
                let b = self.bosses.bars.get_mut(bar).expect("checked");
                // BossBarCommands.setName: Component.equals, not its JSON spelling.
                if canonical_component(&b.name) == canonical_component(&name) {
                    return Err(err("commands.bossbar.set.name.unchanged", &[]));
                }
                b.name = name;
                let s = shown(self);
                self.feedback(Text::translate("commands.bossbar.set.name.success", &[s]));
                Ok(0)
            }
            "bossbar.set.color" | "bossbar.set.style" => {
                let color = id.ends_with("color");
                let b = self.bosses.bars.get_mut(bar).expect("checked");
                let slot = if color { &mut b.color } else { &mut b.style };
                if slot == last {
                    return Err(err(
                        if color {
                            "commands.bossbar.set.color.unchanged"
                        } else {
                            "commands.bossbar.set.style.unchanged"
                        },
                        &[],
                    ));
                }
                *slot = last.to_owned();
                let s = shown(self);
                self.feedback(Text::translate(
                    if color {
                        "commands.bossbar.set.color.success"
                    } else {
                        "commands.bossbar.set.style.success"
                    },
                    &[s],
                ));
                Ok(0)
            }
            "bossbar.set.value" | "bossbar.set.max" => {
                let is_value = id.ends_with("value");
                let v = int(if is_value { "value" } else { "max" });
                let b = self.bosses.bars.get_mut(bar).expect("checked");
                let slot = if is_value { &mut b.value } else { &mut b.max };
                if *slot == v {
                    return Err(err(
                        if is_value {
                            "commands.bossbar.set.value.unchanged"
                        } else {
                            "commands.bossbar.set.max.unchanged"
                        },
                        &[],
                    ));
                }
                *slot = v;
                let s = shown(self);
                self.feedback(Text::translate(
                    if is_value {
                        "commands.bossbar.set.value.success"
                    } else {
                        "commands.bossbar.set.max.success"
                    },
                    &[s, num(v)],
                ));
                Ok(v)
            }
            "bossbar.set.visible" => {
                let visible = matches!(ctx.get("visible"), Some(Arg::Bool(true)));
                let b = self.bosses.bars.get_mut(bar).expect("checked");
                if b.visible == visible {
                    return Err(err(
                        if visible {
                            "commands.bossbar.set.visibility.unchanged.visible"
                        } else {
                            "commands.bossbar.set.visibility.unchanged.hidden"
                        },
                        &[],
                    ));
                }
                b.visible = visible;
                let s = shown(self);
                self.feedback(Text::translate(
                    if visible {
                        "commands.bossbar.set.visible.success.visible"
                    } else {
                        "commands.bossbar.set.visible.success.hidden"
                    },
                    &[s],
                ));
                Ok(0)
            }
            _ => {
                // players [<targets>]: replace the set. No argument clears it.
                let targets = if ctx.get("targets").is_some() {
                    self.entities(ctx, "targets", true)?
                } else {
                    Vec::new()
                };
                let mut uuids = Vec::new();
                let mut names = Vec::new();
                for t in &targets {
                    let Some(uuid) = self.player_target_uuid(*t) else {
                        continue;
                    };
                    if !uuids.contains(&uuid) {
                        uuids.push(uuid);
                        names.push(self.target_name(*t));
                    }
                }
                let b = self.bosses.bars.get_mut(bar).expect("checked");
                let mut had = b.players.clone();
                had.sort();
                let mut next = uuids.clone();
                next.sort();
                if had == next {
                    return Err(err("commands.bossbar.set.players.unchanged", &[]));
                }
                b.players = uuids;
                let n = b.players.len();
                let s = shown(self);
                if n == 0 {
                    self.feedback(Text::translate(
                        "commands.bossbar.set.players.success.none",
                        &[s],
                    ));
                } else {
                    self.feedback(Text::translate(
                        "commands.bossbar.set.players.success.some",
                        &[s, num(targets.len()), format_list(names)],
                    ));
                }
                Ok(n as i32)
            }
        }
    }
    /// A component argument as JSON with its selectors resolved.
    fn component_json(&mut self, ctx: &Context, name: &str) -> R<Comp> {
        let Some(Arg::Str(json)) = ctx.get(name) else {
            return Ok(sb::literal(""));
        };
        let value: Comp =
            serde_json::from_str(json).map_err(|e| err("argument.component.invalid", &[&e]))?;
        Ok(self.resolve_component(value))
    }

    /// Names of the online players in a boss bar's set, in join order.
    fn bossbar_player_names(&self, players: &[[i32; 4]]) -> Vec<Text> {
        self.known_boss_players()
            .into_iter()
            .filter(|(uuid, _)| players.contains(uuid))
            .map(|(_, name)| name)
            .collect()
    }
    /// The players who can be told about a bar: the one in place, then guests.
    fn known_boss_players(&self) -> Vec<([i32; 4], Text)> {
        let mut out = Vec::new();
        if self.player.is_some() && !self.lan_acting_fake {
            out.push((self.acting_uuid(), self.target_name(Target::Player)));
        }
        if let Some(host) = &self.lan {
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online())
            {
                let ints = horizon_client::lan::playerdata::uuid_ints(g.uuid);
                if out.iter().any(|(uuid, _)| *uuid == ints) {
                    continue;
                }
                // `Player::getDisplayName`: the team's formatting, the
                // `/tell` click, the entity hover and the name for shift-click.
                out.push((ints, self.player_text(&g.name, g.uuid)));
            }
        }
        out
    }
    /// The UUID of a player target: the player in place or a guest; None for anything else.
    pub(in crate::game) fn player_target_uuid(&self, target: Target) -> Option<[i32; 4]> {
        match target {
            Target::Player => Some(self.acting_uuid()),
            Target::Guest(conn) => self.lan.as_ref().and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.conn == conn)
                    .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid))
            }),
            _ => None,
        }
    }

    // ---- ServerBossEvent delivery ------------------------------------------------

    /// Mirrors the four boss-bar sources checked in [`Self::boss_events_for`]:
    /// custom `/bossbar`s, dimensions with an Ender Dragon fight, active Overworld raids,
    /// and live Wither mobs.
    fn has_boss_bar_sources(&self) -> bool {
        !self.bosses.bars.bars.is_empty()
            || self.dimension_type().has_ender_dragon_fight
            || (self.dim == Dim::Overworld && !self.raiding.raids.map.is_empty())
            || self
                .mobs
                .iter()
                .any(|m| !m.removed && m.alive() && m.species() == Species::Wither)
    }

    /// Whether any local or online remote viewer currently has sent boss bars
    /// that may need updating or removal even when this region has no local
    /// boss-bar sources.
    fn has_sent_boss_bars(&self) -> bool {
        !self.bosses.sent.is_empty()
            || self.lan.as_ref().is_some_and(|host| {
                host.hub
                    .guests
                    .iter()
                    .any(|g| g.placed && g.participates_online() && !g.sent_boss_bars.is_empty())
            })
    }

    /// What a viewer (local player or remote guest) was last sent for a bar:
    /// progress, color, overlay and the darken, music and fog flags.
    #[cfg(test)]
    pub(super) fn boss_sent_state(
        &self,
        viewer: u128,
        bar: u128,
    ) -> Option<(f32, i32, i32, bool, bool, bool)> {
        let sent = self
            .bosses
            .sent
            .get(&viewer)
            .and_then(|bars| bars.get(&bar))
            .or_else(|| {
                self.lan.as_ref().and_then(|host| {
                    host.hub
                        .guests
                        .iter()
                        .find(|g| g.uuid == viewer)
                        .and_then(|g| g.sent_boss_bars.get(&bar))
                })
            })?;
        Some((
            sent.progress,
            sent.color,
            sent.overlay,
            sent.darken,
            sent.music,
            sent.fog,
        ))
    }

    /// Tell every viewer the boss events they should be seeing. The window
    /// that simulates the world applies them to its own overlay; everyone
    /// else gets `ClientboundBossEventPacket`s.
    pub(super) fn publish_boss_bars(&mut self) {
        if self.remote.is_some() {
            return;
        }
        self.load_bossbars();
        if !self.has_boss_bar_sources() && !self.has_sent_boss_bars() {
            return;
        }
        self.update_dragon_bar_name();
        let now = boss_overlay::now_millis();
        let viewers = self.boss_viewers();
        if self.lan_acting.is_none() {
            let live_local: HashSet<u128> =
                viewers.iter().filter(|v| v.local).map(|v| v.uuid).collect();
            self.bosses.sent.retain(|id, _| live_local.contains(id));
        }
        let mut packets = Vec::new();
        for viewer in &viewers {
            let desired = self.boss_events_for(viewer);
            for event in self.diff_boss_events(viewer, desired) {
                if viewer.local {
                    self.boss_overlay.apply(&event, now);
                } else if let Some(conn) = viewer.conn {
                    packets.push((conn, C::BossEvent(event)));
                }
            }
        }
        if packets.is_empty() {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for (conn, packet) in &packets {
            host.hub.send_to(*conn, packet);
        }
    }
    /// `EnderDragonFight.updateDragon`: the fight's dragon's custom name
    /// becomes the bar's, and stays after the name is removed.
    fn update_dragon_bar_name(&mut self) {
        // `EnderDragon.aiStep` calls `updateDragon` only while it has AI (and
        // is alive); `kill`/`tickDeath` call it too, so a dead dragon updates.
        let ticks = self.dragon.as_ref().is_some_and(|d| !d.alive() || !d.no_ai);
        if !ticks || !self.is_fight_dragon() {
            return;
        }
        let custom = self
            .dragon
            .as_ref()
            .filter(|d| d.id != 0)
            .and_then(|d| self.persist_raw(d.id))
            .and_then(|raw| raw.get("CustomName"))
            .cloned();
        if let Some(custom) = custom {
            self.bosses.dragon_name = Some(json_to_tag(
                &horizon_client::entity_nbt::name_text(&custom).component(),
            ));
        }
    }
    fn boss_viewers(&self) -> Vec<Viewer> {
        let mut out =
            Vec::with_capacity(1 + self.lan.as_ref().map_or(0, |host| host.hub.guests.len()));
        // While `as_guest` has swapped a guest in, the host's own position
        // is not in place. Their overlay updates once the tick puts it back.
        let local =
            self.serving.is_none() && self.options.dedicated.is_none() && self.lan_acting.is_none();
        if local && let Some(p) = &self.player {
            let ints = self.level.player_uuid.unwrap_or_else(|| self.acting_uuid());
            out.push(Viewer {
                uuid: horizon_client::lan::playerdata::ints_uuid(ints),
                ints,
                at: [p.position.x, p.position.y, p.position.z],
                alive: !p.health.dead_or_dying(),
                here: true,
                local: true,
                conn: None,
                guest_index: None,
                view_chunks: self.settings.render_distance,
            });
        }
        if let Some(host) = &self.lan {
            for (index, g) in host.hub.guests.iter().enumerate() {
                if !g.placed || !g.participates_online() {
                    continue;
                }
                if out.iter().any(|v| v.uuid == g.uuid) {
                    continue;
                }
                out.push(Viewer {
                    uuid: g.uuid,
                    ints: horizon_client::lan::playerdata::uuid_ints(g.uuid),
                    at: g.position,
                    alive: !g.dead,
                    here: g.dimension == self.dim.id(),
                    local: false,
                    conn: Some(g.conn),
                    guest_index: Some(index),
                    view_chunks: g.view_distance,
                });
            }
        }
        out
    }
    /// Custom bars (`CustomBossEvents.onPlayerConnect` sends them as a player
    /// joins), then the dragon, withers and the raid.
    fn boss_events_for(&self, viewer: &Viewer) -> Vec<SentBossBar> {
        let mut out = Vec::new();
        for b in &self.bosses.bars.bars {
            if !b.visible || !b.players.contains(&viewer.ints) {
                continue;
            }
            out.push(SentBossBar {
                id: b.uuid,
                name: json_to_tag(&b.name),
                progress: b.progress(),
                color: color_index(&b.color),
                overlay: style_index(&b.style),
                darken: b.darken,
                music: b.music,
                fog: b.fog,
                scope: SentBossBarScope::Global,
            });
        }
        if viewer.here
            && let Some(progress) = self.dragon_boss_progress(viewer.at, viewer.alive)
        {
            out.push(SentBossBar {
                id: bossbar::stable_uuid("minecraft:ender_dragon"),
                name: self
                    .bosses
                    .dragon_name
                    .clone()
                    .unwrap_or_else(|| translate_tag("entity.minecraft.ender_dragon")),
                progress,
                color: 0,
                overlay: 0,
                darken: false,
                music: true,
                fog: true,
                scope: SentBossBarScope::Level(self.dim.id().to_owned()),
            });
        }
        if viewer.here {
            let range = f64::from(10.min(viewer.view_chunks.max(0)) * 16);
            for m in self
                .mobs
                .iter()
                .filter(|m| m.species() == Species::Wither && m.alive() && !m.removed)
            {
                let (dx, dz) = (m.position.x - viewer.at[0], m.position.z - viewer.at[2]);
                if dx * dx + dz * dz > range * range {
                    continue;
                }
                let progress = if m.extra.counter > 0 {
                    1.0 - m.extra.counter as f32 / horizon_client::mobs::wither::INVULNERABLE as f32
                } else {
                    (m.health / m.attrs.max_health).clamp(0.0, 1.0)
                };
                let name = if let Some(text) = &m.custom_name_text {
                    json_to_tag(&text.component())
                } else if let Some(name) = &m.custom_name {
                    Tag::String(name.as_str().into())
                } else {
                    translate_tag("entity.minecraft.wither")
                };
                out.push(SentBossBar {
                    id: super::lan::entity_uuid(m.id),
                    name,
                    progress,
                    color: 5,
                    overlay: 0,
                    darken: true,
                    music: false,
                    fog: false,
                    scope: SentBossBarScope::Level(self.dim.id().to_owned()),
                });
            }
        }
        if viewer.here {
            for (id, name, progress) in self.raid_bars_at(viewer.uuid) {
                out.push(SentBossBar {
                    id: bossbar::stable_uuid(&format!("raid:{id}")),
                    name,
                    progress,
                    color: 2,
                    overlay: 2,
                    darken: false,
                    music: false,
                    fog: false,
                    scope: SentBossBarScope::Level(self.dim.id().to_owned()),
                });
            }
        }
        out
    }
    /// The packets that take `viewer` from what it was last sent to `desired`
    /// (`ServerBossEvent`'s broadcasts).
    fn diff_boss_events(
        &mut self,
        viewer: &Viewer,
        desired: Vec<SentBossBar>,
    ) -> Vec<play::BossEvent> {
        let dim = self.dim.id().to_owned();
        if let Some(index) = viewer.guest_index {
            let Some(host) = self.lan.as_mut() else {
                return Vec::new();
            };
            if desired.is_empty() && host.hub.guests[index].sent_boss_bars.is_empty() {
                return Vec::new();
            }
            return host.hub.guests.update_nameless(index, |g| {
                diff_sent_boss_bars(&mut g.sent_boss_bars, desired, &dim, viewer.here)
            });
        }
        if desired.is_empty() && !self.bosses.sent.contains_key(&viewer.uuid) {
            return Vec::new();
        }
        let sent = self.bosses.sent.entry(viewer.uuid).or_default();
        let out = diff_sent_boss_bars(sent, desired, &dim, viewer.here);
        if sent.is_empty() {
            self.bosses.sent.remove(&viewer.uuid);
        }
        out
    }
    /// `ClientPacketListener.handleBossUpdate`.
    pub(super) fn apply_boss_event(&mut self, packet: &play::BossEvent) {
        self.boss_overlay.apply(packet, boss_overlay::now_millis());
    }
}

fn translate_tag(key: &str) -> Tag {
    Tag::compound([("translate", Tag::String(key.into()))])
}
fn color_index(color: &str) -> i32 {
    bossbar::COLORS
        .iter()
        .position(|c| *c == color)
        .unwrap_or(6) as i32
}
fn style_index(style: &str) -> i32 {
    bossbar::STYLES
        .iter()
        .position(|s| *s == style)
        .unwrap_or(0) as i32
}

fn diff_sent_boss_bars(
    sent: &mut HashMap<u128, SentBossBar>,
    desired: Vec<SentBossBar>,
    dim: &str,
    viewer_here: bool,
) -> Vec<play::BossEvent> {
    if desired.is_empty() && sent.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let event = |id, action| play::BossEvent { id, action };
    sent.retain(|id, prev| {
        if desired.iter().any(|e| e.id == *id) {
            return true;
        }
        // When this tick is for the viewer's current dimension, `desired` is
        // authoritative for every bar (including stale bars carried over from
        // another dimension or region). When ticking a different dimension than
        // the viewer's current one, remove global bars and bars belonging to
        // this dimension, but leave level-scoped bars from other dimensions
        // alone so they do not flicker off and back on across level ticks.
        let should_remove = viewer_here
            || match &prev.scope {
                SentBossBarScope::Global => true,
                SentBossBarScope::Level(bar_dim) => bar_dim == dim,
            };
        if should_remove {
            out.push(event(*id, BossAction::Remove));
            false
        } else {
            true
        }
    });
    for offer in desired {
        let Some(prev) = sent.get(&offer.id) else {
            out.push(event(
                offer.id,
                BossAction::Add {
                    name: offer.name.clone(),
                    progress: offer.progress,
                    color: offer.color,
                    overlay: offer.overlay,
                    darken: offer.darken,
                    music: offer.music,
                    fog: offer.fog,
                },
            ));
            sent.insert(offer.id, offer);
            continue;
        };
        let id = offer.id;
        if prev.progress != offer.progress {
            let progress = offer.progress;
            out.push(event(id, BossAction::UpdateProgress { progress }));
        }
        if prev.name != offer.name {
            let name = offer.name.clone();
            out.push(event(id, BossAction::UpdateName { name }));
        }
        if (prev.color, prev.overlay) != (offer.color, offer.overlay) {
            let (color, overlay) = (offer.color, offer.overlay);
            out.push(event(id, BossAction::UpdateStyle { color, overlay }));
        }
        if (prev.darken, prev.music, prev.fog) != (offer.darken, offer.music, offer.fog) {
            let (darken, music, fog) = (offer.darken, offer.music, offer.fog);
            out.push(event(
                id,
                BossAction::UpdateProperties { darken, music, fog },
            ));
        }
        sent.insert(id, offer);
    }
    out
}

struct Viewer {
    uuid: u128,
    ints: [i32; 4],
    at: [f64; 3],
    alive: bool,
    here: bool,
    local: bool,
    conn: Option<u32>,
    guest_index: Option<usize>,
    view_chunks: i32,
}

#[cfg(test)]
pub(super) mod audience_tests {
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::Arc;

    pub(in crate::game) fn add_real_and_fake(game: &mut super::super::Game<'_>) {
        game.player = None;
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        game.lan_host(
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::lan(0, "audience-test".into(), 20)
            },
            config,
        )
        .unwrap();
        let host = game.lan.as_mut().unwrap();
        let conn = host.hub.lan.shared.next_id().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut real = Guest::new(
            Joined {
                conn,
                uuid: 1,
                name: "real".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::default(),
                address: ([127, 0, 0, 1], 1).into(),
                expected: false,
            },
            1,
            [0.0, 100.0, 0.0],
            10,
        );
        real.placed = true;
        host.hub.guests.push(real);
        // The real guest took entity id 1: the fake made next takes the one after it.
        game.next_entity = game.next_entity.max(1);
        let level = game.level(game.dim.id()).unwrap();
        game.fake_player(level, 2, "fake").unwrap();
        let guests = &mut game.lan.as_mut().unwrap().hub.guests;
        let index = guests.iter().position(|g| g.uuid == 2).unwrap();
        guests.update(index, |g| g.position = [0.0, 100.0, 0.0]);
    }

    #[test]
    #[ignore = "daily"]
    fn fake_players_are_not_boss_viewers() {
        super::super::native_entity_refs::tests::with_game(|game| {
            add_real_and_fake(game);
            let viewers = game.boss_viewers();
            assert!(
                viewers
                    .iter()
                    .any(|v| v.uuid == 1 && v.here && v.at == [0.0, 100.0, 0.0])
            );
            assert!(!viewers.iter().any(|v| v.uuid == 2));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn non_end_dimension_with_dragon_fight_does_not_skip_boss_bars() {
        use horizon_core::LevelKey;
        use horizon_world::dimension_type::DimensionFacts;

        crate::game::in_own_process(
            "game::bossbars::audience_tests::non_end_dimension_with_dragon_fight_does_not_skip_boss_bars",
            || {
                struct ResetLevelFacts;
                impl Drop for ResetLevelFacts {
                    fn drop(&mut self) {
                        DimensionFacts::set_levels(Vec::new());
                    }
                }

                super::super::native_entity_refs::tests::with_game(|game| {
                    assert_eq!(game.dim, super::Dim::Overworld);
                    assert!(!game.dimension_type().has_ender_dragon_fight);
                    assert!(!game.has_boss_bar_sources());

                    let _facts_lock = crate::game::world_loading::dimension_facts_test_lock();
                    let _guard = ResetLevelFacts;
                    let mut own = DimensionFacts::overworld().clone();
                    own.has_ender_dragon_fight = true;
                    DimensionFacts::set_levels(vec![(LevelKey::OVERWORLD, own)]);
                    assert!(game.dimension_type().has_ender_dragon_fight);
                    assert!(game.has_boss_bar_sources());
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn removing_all_boss_bars_prunes_sent_entries_and_reenables_skip() {
        use horizon_client::{boss_overlay, motion::PlayerMotion, scoreboard as sb};
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.load_bossbars();
            assert!(!game.has_boss_bar_sources());
            assert!(game.bosses.sent.is_empty());

            assert!(game.bosses.add_bar("test:skip_reset", sb::literal("Test")));
            let ints = game.level.player_uuid.unwrap_or_else(|| game.acting_uuid());
            game.bosses
                .bars
                .get_mut("test:skip_reset")
                .unwrap()
                .players
                .push(ints);
            game.publish_boss_bars();
            assert!(!game.bosses.sent.is_empty());
            assert!(
                !game
                    .boss_overlay
                    .bars(boss_overlay::now_millis())
                    .is_empty()
            );

            game.bosses.remove_bar("test:skip_reset");
            game.publish_boss_bars();
            assert!(!game.has_boss_bar_sources());
            assert!(
                game.bosses.sent.is_empty(),
                "empty viewer maps must be pruned so publish_boss_bars can skip again"
            );
            assert!(
                game.boss_overlay
                    .bars(boss_overlay::now_millis())
                    .is_empty()
            );
        });
    }

    fn drain_boss_events(
        rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>,
    ) -> Vec<horizon_protocol::packets::play::BossEvent> {
        use horizon_client::lan::Out;
        use horizon_protocol::packets::play::Clientbound as C;

        let mut events = Vec::new();
        let mut push_body = |body: Vec<u8>| {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            if let Ok(id) = reader.varint()
                && let Ok(C::BossEvent(ev)) = C::decode(id, reader.rest())
            {
                events.push(ev);
            }
        };
        for out in rx.try_iter() {
            match out {
                Out::Packet(body) => push_body(body),
                Out::Packets(batch) => {
                    for body in batch {
                        push_body(body);
                    }
                }
                Out::Disconnect(_) => {}
            }
        }
        events
    }

    fn setup_lan_guest(
        game: &mut super::super::Game<'_>,
        uuid: u128,
        at: [f64; 3],
    ) -> (u32, std::sync::mpsc::Receiver<horizon_client::lan::Out>) {
        game.player = None;
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        game.lan_host(
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::lan(0, "bossbar-region-test".into(), 20)
            },
            config,
        )
        .unwrap();
        let host = game.lan.as_mut().unwrap();
        let conn = host.hub.lan.shared.next_id().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid,
                name: "guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::default(),
                address: ([127, 0, 0, 1], 1).into(),
                expected: false,
            },
            1,
            at,
            10,
        );
        guest.placed = true;
        host.hub.guests.push(guest);
        game.next_entity = game.next_entity.max(1);
        (conn, rx)
    }

    #[test]
    #[ignore = "daily"]
    fn guest_moving_to_quiet_region_receives_boss_event_remove() {
        use horizon_core::geometry::Vec3;
        use horizon_protocol::packets::play::BossAction;

        super::super::native_entity_refs::tests::with_game(|region_a| {
            let (conn, rx) = setup_lan_guest(region_a, 101, [0.5, 64.0, 0.5]);
            let mut region_b = super::super::regions::tests::spare_game(region_a);
            region_b.player = None;
            region_b.lan = Some(region_a.lan.as_ref().unwrap().region_shell());
            region_b.load_bossbars();

            // Spawn a Wither in Region A and publish boss bars to the guest.
            let wither_kind = region_a
                .res
                .mob_types()
                .get("minecraft:wither")
                .unwrap()
                .clone();
            let wither =
                horizon_client::mobs::Mob::new(55, wither_kind, Vec3::new(4.5, 64.0, 4.5), 0.0);
            let wither_bar_id = super::super::lan::entity_uuid(wither.id);
            region_a.mobs.push(wither);

            region_a.publish_boss_bars();
            let added = drain_boss_events(&rx);
            assert!(
                added
                    .iter()
                    .any(|e| e.id == wither_bar_id && matches!(e.action, BossAction::Add { .. })),
                "guest should receive Wither BossAction::Add in Region A"
            );

            // Transfer the guest to Region B, which has no boss-bar sources.
            let dim = region_a.dim;
            let kit = region_a
                .lan
                .as_mut()
                .unwrap()
                .take_player_kit(conn, dim)
                .expect("guest kit");
            region_b.lan.as_mut().unwrap().give_player_kit(kit, dim);

            assert!(!region_b.has_boss_bar_sources());
            assert!(
                region_b.has_sent_boss_bars(),
                "transferred guest must carry sent boss-bar state so quiet Region B does not skip"
            );

            // Region A ticking after the guest left must not emit anything stale.
            region_a.publish_boss_bars();
            assert!(drain_boss_events(&rx).is_empty());

            // Region B's next publish_boss_bars must emit BossAction::Remove.
            region_b.publish_boss_bars();
            let removed = drain_boss_events(&rx);
            assert!(
                removed
                    .iter()
                    .any(|e| e.id == wither_bar_id && matches!(e.action, BossAction::Remove)),
                "quiet Region B must emit BossAction::Remove for stale boss bar carried from Region A"
            );
            assert!(
                !region_b.has_sent_boss_bars(),
                "after removal, Region B must re-enable the fast-path skip"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn raid_victory_bar_removed_on_celebration_end_and_region_transfer() {
        use horizon_client::{bossbar, chunk::Chunk, raid::Status};
        use horizon_core::{geometry::Vec3, position::ChunkPos};
        use horizon_protocol::packets::play::BossAction;

        super::super::native_entity_refs::tests::with_game(|region_a| {
            let (conn, rx) = setup_lan_guest(region_a, 202, [8.5, 200.0, 8.5]);
            for x in -5..5 {
                for z in -5..5 {
                    region_a
                        .world
                        .chunks
                        .insert((x, z), Arc::new(Chunk::empty(x, z)));
                    let _ = region_a.block_ticks.add_empty_chunk(ChunkPos::new(x, z));
                }
            }
            let villager_kind = region_a
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let mut villager =
                horizon_client::mobs::Mob::new(162, villager_kind, Vec3::new(3.5, 200.0, 2.5), 0.0);
            villager.no_ai = true;
            villager.extra.bed = Some([2, 200, 1]);
            region_a.mobs.push(villager);

            // Create a raid and put it into Victory celebration.
            let raid_id = region_a
                .create_or_extend_raid([8, 200, 8], Some(0))
                .expect("raid created");
            let raid_bar_id = bossbar::stable_uuid(&format!("raid:{raid_id}"));
            {
                let raid = region_a.raiding.raids.get_mut(raid_id).unwrap();
                raid.started = true;
                raid.status = Status::Victory;
                raid.celebration_ticks = 19;
            }
            // Tick hits celebration_ticks == 20: update_players adds guest and sets Victory bar.
            region_a.tick_raids();
            region_a.publish_boss_bars();
            let added = drain_boss_events(&rx);
            assert!(
                added
                    .iter()
                    .any(|e| e.id == raid_bar_id && matches!(e.action, BossAction::Add { .. })),
                "guest should receive Raid Victory BossAction::Add"
            );

            // Case 1: Guest stays in the same region until celebration ends (600 ticks).
            region_a
                .raiding
                .raids
                .get_mut(raid_id)
                .unwrap()
                .celebration_ticks = 599;
            region_a.tick_raids();
            region_a.publish_boss_bars();
            let ended = drain_boss_events(&rx);
            assert!(
                ended
                    .iter()
                    .any(|e| e.id == raid_bar_id && matches!(e.action, BossAction::Remove)),
                "ending Raid Victory celebration must emit BossAction::Remove"
            );

            // Case 2: Guest sees a Raid Victory bar in Region A, then transfers to quiet Region B.
            // Tick once to reap the stopped raid first, then create a fresh Victory raid.
            region_a.tick_raids();
            let raid_id_2 = region_a
                .create_or_extend_raid([8, 200, 8], Some(0))
                .expect("second raid created");
            let raid_bar_id_2 = bossbar::stable_uuid(&format!("raid:{raid_id_2}"));
            {
                let raid = region_a.raiding.raids.get_mut(raid_id_2).unwrap();
                raid.started = true;
                raid.status = Status::Victory;
                raid.celebration_ticks = 19;
            }
            region_a.tick_raids();
            region_a.publish_boss_bars();
            let added_2 = drain_boss_events(&rx);
            assert!(
                added_2
                    .iter()
                    .any(|e| e.id == raid_bar_id_2 && matches!(e.action, BossAction::Add { .. })),
                "guest should receive second Raid Victory BossAction::Add"
            );

            let mut region_b = super::super::regions::tests::spare_game(region_a);
            region_b.player = None;
            region_b.lan = Some(region_a.lan.as_ref().unwrap().region_shell());
            region_b.load_bossbars();

            let dim = region_a.dim;
            let kit = region_a
                .lan
                .as_mut()
                .unwrap()
                .take_player_kit(conn, dim)
                .expect("guest kit");
            region_b.lan.as_mut().unwrap().give_player_kit(kit, dim);

            assert!(!region_b.has_boss_bar_sources());
            region_b.publish_boss_bars();
            let removed_2 = drain_boss_events(&rx);
            assert!(
                removed_2
                    .iter()
                    .any(|e| e.id == raid_bar_id_2 && matches!(e.action, BossAction::Remove)),
                "quiet Region B must emit BossAction::Remove for Raid Victory bar carried from Region A"
            );
            assert!(!region_b.has_sent_boss_bars());
        });
    }
}

#[cfg(test)]
#[path = "tests/bossbar_names_tests.rs"]
mod bossbar_names_tests;

#[cfg(test)]
mod listing_tests {
    use super::*;

    fn ids(state: &BossState) -> Vec<&str> {
        state
            .listed_bars()
            .into_iter()
            .map(|bar| bar.id.as_str())
            .collect()
    }

    #[test]
    fn bossbar_listing_uses_identifier_hash_order_and_current_names() {
        let mut state = BossState::default();
        state.add_bar("audit:test", sb::literal("Title"));
        state.bars.get_mut("audit:test").unwrap().name = sb::literal("Other");
        state.add_bar("audit:second", sb::literal("Second"));
        assert_eq!(ids(&state), ["audit:second", "audit:test"]);
        let names: Vec<_> = state
            .listed_bars()
            .into_iter()
            .map(|b| b.name.clone())
            .collect();
        assert_eq!(names, [sb::literal("Second"), sb::literal("Other")]);
    }

    #[test]
    fn bossbar_listing_retains_resize_history_after_removals() {
        let mut state = BossState::default();
        state.add_bar("audit:test", sb::literal("Title"));
        state.add_bar("audit:second", sb::literal("Second"));
        for i in 0..11 {
            state.add_bar(&format!("audit:bar{i}"), sb::literal("Extra"));
        }
        for i in 0..11 {
            state.remove_bar(&format!("audit:bar{i}"));
        }
        // After the 13th put, HashMap keeps its 32-slot table. These keys
        // occupy buckets 11 and 24, rather than buckets 11 and 8 at size 16.
        assert_eq!(ids(&state), ["audit:test", "audit:second"]);
        state.remove_bar("audit:test");
        state.remove_bar("audit:second");
        assert!(ids(&state).is_empty());
        state.add_bar("audit:test", sb::literal("Again"));
        state.add_bar("audit:second", sb::literal("Second"));
        assert_eq!(ids(&state), ["audit:test", "audit:second"]);
    }

    #[test]
    fn bossbar_listing_rebuilds_for_the_loaded_store() {
        let mut state = BossState::default();
        state.bars.add("audit:test", sb::literal("Title"));
        state.bars.add("audit:second", sb::literal("Second"));
        state.rebuild_listing();
        assert_eq!(ids(&state), ["audit:second", "audit:test"]);
    }

    #[test]
    fn diff_sent_boss_bars_respects_dimension_scope_and_removes_stale_bars() {
        let mut sent = HashMap::new();
        let end_bar = SentBossBar {
            id: 1,
            name: translate_tag("entity.minecraft.ender_dragon"),
            progress: 0.75,
            color: 0,
            overlay: 0,
            darken: false,
            music: true,
            fog: true,
            scope: SentBossBarScope::Level(Dim::End.id().to_owned()),
        };
        sent.insert(end_bar.id, end_bar);

        // Overworld ticking while the guest is still in the End (`viewer_here == false`)
        // must not remove the End's dragon bar.
        let events = diff_sent_boss_bars(&mut sent, Vec::new(), Dim::Overworld.id(), false);
        assert!(events.is_empty());
        assert!(sent.contains_key(&1));

        // Once the guest is in the Overworld (`viewer_here == true`), the Overworld tick
        // is authoritative and removes the stale End dragon bar.
        let events = diff_sent_boss_bars(&mut sent, Vec::new(), Dim::Overworld.id(), true);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, 1);
        assert!(matches!(events[0].action, BossAction::Remove));
        assert!(sent.is_empty());
    }
}

#[cfg(test)]
#[path = "tests/bossbar_store_tests.rs"]
mod bossbar_store_tests;
