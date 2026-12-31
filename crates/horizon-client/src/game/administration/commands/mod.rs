//! Command execution (the `execute` side of each vanilla command class):
//! entity selectors resolved against the game, vanilla feedback and errors.
mod admin;
mod clear;
#[cfg(test)]
mod clear_give_enchant_tests;
mod clone;
mod clone_payload;
mod command_host;
pub(super) mod compute;
mod data;
mod difficulty;
mod display_names;
pub(super) use data::{place_summoned, strip_finalize_tree};
mod effects;
pub(super) mod execute;
pub(super) mod extra;
mod give;
mod item_count;
mod item_predicate;
pub(in crate::game) mod items;
pub(in crate::game) mod message;
mod misc;
mod modprofile;
mod place;
mod players;
mod position_args;
pub(super) mod pregen;
mod profiles;
/// A dedicated server with two operators online, for the console's tests.
#[cfg(test)]
pub(in crate::game) use profiles::save_all_command_tests::{server_with_two_operators, world};
pub(in crate::game) mod anticheat;
pub(in crate::game) mod provenance;
mod raid;
pub(in crate::game) mod region_scatter;
mod say;
mod selector_bounds;
#[cfg(test)]
mod setblock_side_data_tests;
mod summon;
mod targets;
#[cfg(test)]
mod team_chat_tests;
pub(in crate::game) mod terrain_cmds;
mod test_locate;
mod test_runs;
mod text_commands;
mod tp_motion;
mod world_cmds;

use super::{Dim, Game, Screen, chat::PLAYER_NAME, vehicle_teleport::TeleportMotion};
use horizon_client::{
    command::{
        Arg, CommandError, Context, Reader,
        args::{BlockInput, Coordinates, GameMode, ItemInput, Selector, Sort},
        vanilla::DIFFICULTIES,
    },
    gamerules::{self, Value},
    items::ItemStack,
    text::{self, Style, Text},
};
use horizon_core::{geometry::Vec3, java_number::float_to_string};
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::registry::BlockStateId;

pub(super) type R<T> = Result<T, CommandError>;

/// One execution of a guest's `/save-all`, deferred to the end of their turn:
/// the feedback decisions `CommandSourceStack.sendSuccess` and
/// `broadcastToAdmins` make when the command runs, which is not when the save
/// happens.
pub(in crate::game) struct DeferredSaveAll {
    /// `getDisplayName` of the source that ran it, for its admin line.
    pub who: Text,
    /// `withSuppressedOutput`: the source hears nothing and tells nobody.
    pub silent: bool,
    /// `CommandSource.acceptsSuccess()`: the source takes the success line.
    pub to_source: bool,
    /// `GameRules.SEND_COMMAND_FEEDBACK`: the other operators hear it.
    pub to_operators: bool,
    /// `GameRules.LOG_ADMIN_COMMANDS`: a dedicated server's console logs it.
    pub to_console: bool,
}

/// An entity a selector found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Target {
    /// The player in place: the host's, or the guest whose turn it is.
    Player,
    /// Another player of a hosted world or server: a guest by connection
    /// (game/administration/commands/players.rs).
    Guest(u32),
    Mob(u32),
    Item(u32),
    /// An experience orb, by its entity id.
    Orb(u32),
    /// A projectile, by its entity id.
    Projectile(u32),
    Stand(u32),
    Frame(u32),
    Painting(u32),
    Boat(u32),
    Cart(u32),
    /// An entity of a type Horizon does not simulate (markers, displays,
    /// interactions...): kept as its saved data at a position.
    Other(u32),
    /// Active evoker fangs, including command-loaded ones.
    Fangs(u32),
    /// An End crystal, by its entity id (`minecraft:end_crystal`).
    Crystal(u32),
    /// The Ender Dragon, by its entity id (`minecraft:ender_dragon`).
    Dragon(u32),
    /// One of the dragon's eight `EnderDragonPart`s, by its own entity id (the
    /// eight after the dragon's). Only a mod's handle names one: a part is no
    /// selector's, command's or save's entity.
    DragonPart(u32),
    /// A primed TNT, by its entity id (`minecraft:tnt`).
    Tnt(u32),
    /// A cushion, by its entity id (`minecraft:cushion`).
    Cushion(u32),
    /// A falling block, by its entity id (`minecraft:falling_block`).
    Falling(u32),
    /// A firework rocket, by its entity id (`minecraft:firework_rocket`).
    Rocket(u32),
    /// A thrown trident, by its entity id (`minecraft:trident`).
    Trident(u32),
    /// An ominous item spawner, by its entity id (`minecraft:ominous_item_spawner`).
    Spawner(u32),
    /// A simulated lingering, creeper or dragon area-effect cloud.
    Cloud(u32),
    /// A general entity row, by its entity id (arismoko/horizon#792).
    General(u32),
    /// A cast fishing hook (`minecraft:fishing_bobber`), which lives with the
    /// player who cast it. Only a mod's handle names one.
    Hook(u32),
    /// The fence knot a lead tie made, by entity id.
    Knot(u32),
}
macro_rules! target_entity_mut {
    ($game:expr, $target:expr, $e:ident => $body:expr) => {{
        use super::entity::Entity as _;
        let handle = $game.entity_handles().find(|h| {
            super::entity::with_entity!($game, *h, entity => entity.selector_target() == Some($target))
        });
        if let Some(handle) = handle {
            super::entity::with_entity_mut!($game, handle, $e => $body);
        }
    }};
}

/// `Entity.setXRot`: wrap before clamping the pitch.
pub(super) fn entity_pitch(pitch: f32) -> f32 {
    (pitch % 360.0).clamp(-90.0, 90.0)
}

/// `PositionMoveRotation.calculateAbsolute` and `TeleportCommand.performTeleport`.
pub(super) fn teleport_velocity(velocity: Vec3, relative: [bool; 3], fall_flying: bool) -> Vec3 {
    Vec3::new(
        if relative[0] { velocity.x } else { 0.0 },
        if relative[1] && fall_flying {
            velocity.y
        } else {
            0.0
        },
        if relative[2] { velocity.z } else { 0.0 },
    )
}

/// An entity of a type Horizon does not simulate: its compound lives in the
/// entity memory (`persist.raw`), its position and rotation here.
#[derive(Clone, Debug)]
pub(in crate::game) struct OtherEntity {
    /// Entity-owned registration metadata; content clones are detached.
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub(in crate::game) join: horizon_client::join_seq::JoinSeq,
    pub id: u32,
    pub kind: String,
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub item_transformation: Option<super::persist::ItemDisplayTransformation>,
    /// A `minecraft:interaction` saved settings; None for every other kind.
    pub interaction: Option<super::interactions::InteractionState>,
    /// Only explicitly loaded leash knots own this BlockAttachedEntity check counter.
    pub knot_check: Option<u8>,
    /// A summoned or loaded `minecraft:eye_of_ender`'s flight; None for every other kind.
    pub eye: Option<super::end::SummonedEye>,
}

horizon_client::impl_joined!(OtherEntity);
horizon_mod_runtime::impl_attachment_lifetime!(OtherEntity);

pub(super) fn err(key: &str, args: &[&dyn std::fmt::Display]) -> CommandError {
    CommandError::tr(key, args)
}
/// A natural fence knot is only read by commands here: one that would move
/// or remove it fails as a whole instead of skipping it, so it never
/// reports a change it did not make (#13036).
/// The targets a command that moves or kills entities acts on: a natural leash knot is
/// listed for selectors and `/data` but not changed yet, so it is left out, as before it was
/// listed. A selector that found only knots finds no entity.
pub(in crate::game) fn without_knots(targets: Vec<Target>) -> R<Vec<Target>> {
    let found = !targets.is_empty();
    let kept: Vec<Target> = targets
        .into_iter()
        .filter(|t| !matches!(t, Target::Knot(_)))
        .collect();
    if found && kept.is_empty() {
        return Err(err("argument.entity.notfound.entity", &[]));
    }
    Ok(kept)
}
/// `EntityType.getDescriptionId`: `entity.<namespace>.<path>`.
fn entity_name_key(id: &str) -> String {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    format!("entity.{namespace}.{}", path.replace('/', "."))
}
fn texts(args: &[Text]) -> Vec<Text> {
    args.to_vec()
}
/// String.format(Locale.ROOT, "%.<decimals>f"): Java rounds the shortest
/// decimal text half-up, which `{:.N}` (exact value, half-even) does not.
pub(super) fn percent_f(v: f64, decimals: usize) -> String {
    horizon_core::java_number::format_fixed(v, decimals)
}
/// String.format(Locale.ROOT, "%f").
fn format_double(v: f64) -> String {
    percent_f(v, 6)
}
/// `EntitySelectorParser.createRotationPredicate`: the wrapped angle lies in
/// the wrapped range, which runs through 180 when its minimum is above its
/// maximum (defaults 0 and 359).
fn rotation_in((lo, hi): (Option<f64>, Option<f64>), angle: f32) -> bool {
    let min = wrap_degrees(lo.unwrap_or(0.0) as f32);
    let max = wrap_degrees(hi.unwrap_or(359.0) as f32);
    let angle = wrap_degrees(angle);
    if min > max {
        angle >= min || angle <= max
    } else {
        angle >= min && angle <= max
    }
}
/// `Mth.wrapDegrees`.
fn wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

impl Game<'_> {
    /// `native_player_level_change` for a level that was `from` before an experience change.
    pub(super) fn native_player_level_changed(&mut self, from: i32) {
        let to = self.experience.level;
        if from != to
            && mod_api::__private::listened(mod_api::HookId::PlayerLevelChange)
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            self.native_player_level_change(player, &name, from, to);
        }
    }

    /// `PlayerXpEvent.XpChange` for a `Player.giveExperiencePoints` of `amount`
    /// points: the amount to give, or `None` when a mod cancelled it.
    pub(super) fn xp_change(&mut self, amount: i32) -> Option<i32> {
        if !mod_api::__private::listened(mod_api::HookId::PlayerXpChange) {
            return Some(amount);
        }
        let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        else {
            return Some(amount);
        };
        let (mut amount, mut cancel) = (amount, false);
        let player_entity_id = self
            .lan_acting_entity
            .map_or_else(|| self.own_entity_id(), |id| id as i32);
        self.native_player_xp_change(player, player_entity_id, &name, &mut amount, &mut cancel);
        (!cancel).then_some(amount)
    }

    /// Commands.performCommand for a line without its slash. A client mod's
    /// `command` hook is the caller's: this also runs on a server.
    pub(super) fn run_command(&mut self, command: &str) -> bool {
        self.with_command_frame(|game| {
            let d = game.ui.dispatcher.0.clone();
            let parse = d.parse(command, &game.ui.registries);
            let (ctx, id) = match parse.executable() {
                Ok(executable) => executable,
                Err(error) => {
                    game.syntax_failure(&error, command);
                    return false;
                }
            };
            let ctx = ctx.clone();
            game.exec.native_command_input = (id == "native_mod_command").then_some(parse.input);
            let result = game.run_parsed_chain(&parse.context, &ctx);
            let ok = result.is_ok();
            if let Err(e) = result {
                if e.input.is_some() {
                    game.syntax_failure(&e, command);
                } else {
                    game.command_failure(e.message);
                }
            }
            // InventoryChangeTrigger fires as slots change, not on the next tick.
            if game.player.is_some() {
                game.check_inventory_trigger();
            }
            ok
        })
    }
    /// `run_command` with its output suppressed
    /// (`CommandSourceStack.withSuppressedOutput`): the player's own source,
    /// rights and checks, no feedback and no failure in the chat.
    pub(super) fn run_command_quietly(&mut self, command: &str) -> bool {
        let quiet = execute::Source {
            silent: true,
            ..self.player_source()
        };
        self.with_source(quiet, |game| game.run_command(command))
    }
    pub(in crate::game) fn syntax_failure(&mut self, e: &CommandError, command: &str) {
        self.command_failure(e.message.clone());
        let Some(input) = &e.input else { return };
        let cursor = e.cursor.min(input.len());
        let suggest = Style {
            click: Some(text::ClickEvent::SuggestCommand(format!("/{command}"))),
            ..Style::default()
        };
        let mut context = Text::empty();
        if horizon_client::command::java_index(input, cursor) > 10 {
            context.push("...");
        }
        context.push(&input[horizon_client::command::context_start(input, cursor)..cursor]);
        if cursor < input.len() {
            context.push(
                Text::literal(&input[cursor..])
                    .with_color(text::RED)
                    .underlined(),
            );
        }
        context.push(
            Text::translate("command.context.here", &[])
                .with_color(text::RED)
                .italic(),
        );
        self.command_failure(context.with_color(text::GRAY).with_style(&suggest));
    }
    /// CommandSourceStack.sendFailure: red text.
    pub(super) fn command_failure(&mut self, message: Text) {
        if self.command_source.is_some_and(|s| s.silent) {
            return;
        }
        let message = Text::empty().append(message).with_color(text::RED);
        if let Some(block) = self.command_source.and_then(|s| s.block) {
            self.command_block_output(block, message);
            return;
        }
        if let Some(cart) = self.command_source.and_then(|s| s.cart) {
            self.cart_command_output(cart, message);
            return;
        }
        self.system_message(message);
    }
    /// `CommandSourceStack.sendSuccess(message, broadcast)`: routes success feedback to
    /// the originating source (when it accepts success) and, when `broadcast` is true, to
    /// other operators (`send_command_feedback`) and the server log (`log_admin_commands`).
    pub(in crate::game) fn send_success(&mut self, message: Text, broadcast: bool) {
        if self.command_source.is_some_and(|s| s.silent) {
            return;
        }
        if let Some(source) = self.command_source
            && (source.block.is_some() || source.cart.is_some())
        {
            let entity_name = broadcast
                .then(|| source.entity.map(|entity| self.target_name(entity)))
                .flatten();
            let origin = execute::Source {
                dimension: source.origin_dimension,
                ..source
            };
            self.with_source(origin, |game| {
                if let Some(block) = source.block {
                    game.command_block_success(block, message, broadcast, entity_name);
                } else if let Some(cart) = source.cart {
                    game.cart_command_success(cart, message, broadcast, entity_name);
                }
            });
            return;
        }
        if self.accepts_success() {
            self.system_message(message.clone());
        }
        if broadcast {
            self.broadcast_to_admins(message);
        }
    }
    /// `sendSuccess(message, false)`: the source is told (when it takes
    /// success feedback), the operators are not.
    pub(super) fn feedback_unbroadcast(&mut self, message: Text) {
        self.send_success(message, false);
    }
    /// `CommandSource.acceptsSuccess`: a player's source takes success feedback while
    /// `send_command_feedback` is on; the server console's and an RCON client's always do.
    fn accepts_success(&self) -> bool {
        self.console_broadcast.is_some()
            || self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SEND_COMMAND_FEEDBACK)
    }
    /// sendSuccess honouring `send_command_feedback`.
    pub(super) fn feedback(&mut self, message: Text) {
        let broadcast = !message
            .translation_key()
            .is_some_and(|k| admin::QUIET.contains(&k));
        self.send_success(message, broadcast);
    }
    /// `CommandSourceStack.broadcastToAdmins` for a command block or a command
    /// minecart called `name`: `[name: message]`, gray and italic, for every
    /// operator when `send_command_feedback` and for a dedicated server's console when
    /// `log_admin_commands`. Queued: `send_admin_feedback` sends it.
    pub(super) fn broadcast_source_to_admins(&mut self, name: Text, message: Text) {
        let line = Text::translate("chat.type.admin", &[name, message])
            .with_color(text::GRAY)
            .italic();
        let ops = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
        let console = self.is_dedicated_server()
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::LOG_ADMIN_COMMANDS);
        if ops || console {
            self.admin_feedback.push((line, ops, console));
        }
    }
    /// CommandSourceStack.broadcastToAdmins (`sendSuccess` with `broadcast`)
    /// for a guest's command, the host's in a world open to LAN and the
    /// dedicated server console's when `broadcast-console-to-ops` is on:
    /// `[name: message]`, gray and italic, for the other operators when
    /// `send_command_feedback`, and for a player's command on a dedicated
    /// server the console when `log_admin_commands`. Queued while the
    /// command runs; `send_admin_feedback` sends it.
    pub(super) fn broadcast_to_admins(&mut self, message: Text) {
        let who = self.admin_who();
        let (to_operators, to_console) = self.admin_broadcast_rules(self.lan_acting.is_some());
        self.broadcast_to_admins_read(who, to_operators, to_console, message);
    }
    /// The two game rules `broadcastToAdmins` reads, and whether a player's
    /// command logs to a dedicated server's console: `player` is
    /// `this.source != this.server`.
    fn admin_broadcast_rules(&self, player: bool) -> (bool, bool) {
        let ops = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
        // MinecraftServer.sendSystemMessage, unless the server console itself is the source.
        let console = ((self.console_broadcast.is_none() && player) || self.rcon_source)
            && self.is_dedicated_server()
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::LOG_ADMIN_COMMANDS);
        (ops, console)
    }
    /// `broadcast_to_admins` with the two game rules read when the command ran:
    /// a guest's `/save-all` reports with the rules of its command, not of the
    /// end of the turn.
    pub(super) fn broadcast_to_admins_read(
        &mut self,
        who: Text,
        to_operators: bool,
        to_console: bool,
        message: Text,
    ) {
        let informs = match self.console_broadcast {
            Some(broadcast) => broadcast,
            None => self.lan_acting.is_some() || self.lan.is_some(),
        };
        if !informs {
            return;
        }
        if !to_operators && !to_console {
            return;
        }
        let line = Text::translate("chat.type.admin", &[who, message])
            .with_color(text::GRAY)
            .italic();
        self.admin_feedback.push((line, to_operators, to_console));
    }
    /// What a guest's `/save-all` reports once their turn ends, read while the
    /// source that ran it is current: `CommandSourceStack.sendSuccess` and
    /// `broadcastToAdmins` decide from these the moment the command runs.
    pub(super) fn deferred_save_all(&self) -> DeferredSaveAll {
        let (to_operators, to_console) = self.admin_broadcast_rules(self.lan_acting.is_some());
        DeferredSaveAll {
            who: self.admin_who(),
            silent: self.command_source.is_some_and(|s| s.silent),
            to_source: self.accepts_success(),
            to_operators,
            to_console,
        }
    }
    /// Player.getDisplayName: the name (team-formatted), suggesting a
    /// `/tell`, showing the player on hover, inserting the name.
    pub(super) fn player_display_name(&self) -> Text {
        let name = self.acting_player_name();
        if let Some(uuid) = self.lan_acting_uuid {
            return self.player_text(name, uuid);
        }
        let mut displayname = self.target_name(Target::Player);
        horizon_client::lan::hub::native_player_name_format(
            &self.loop_context,
            &Text::literal(name),
            &mut displayname,
        );
        displayname
    }
    pub(super) fn source_position(&self) -> [f64; 3] {
        if let Some(s) = &self.command_source {
            return s.pos;
        }
        match &self.player {
            Some(p) => [p.position.x, p.position.y, p.position.z],
            None => self.server_position(),
        }
    }
    /// MinecraftServer.createCommandSourceStack's position: the corner of
    /// the respawn block (`Vec3.atLowerCornerOf`).
    pub(super) fn server_position(&self) -> [f64; 3] {
        self.spawn.map_or([0.0, 64.0, 0.0], |s| {
            [s.x.floor(), s.y.floor(), s.z.floor()]
        })
    }
    pub(super) fn source_rotation(&self) -> [f32; 2] {
        self.command_source
            .map_or([self.yaw, self.pitch], |s| s.rot)
    }
    /// LocalCoordinates use the anchored position; world coordinates the position.
    pub(super) fn resolve_coords(&self, c: &Coordinates) -> [f64; 3] {
        let origin = match (c, &self.command_source) {
            (Coordinates::Local(_) | Coordinates::LocalXZ(_), Some(s)) => self.anchor_position(s),
            _ => self.source_position(),
        };
        c.position(origin, self.source_rotation())
    }
    pub(super) fn coords(&self, ctx: &Context, name: &str) -> Option<Coordinates> {
        match ctx.get(name) {
            Some(Arg::Coords(c)) => Some(c.clone()),
            _ => None,
        }
    }
    pub(super) fn position_arg(&self, ctx: &Context, name: &str) -> Option<[f64; 3]> {
        self.coords(ctx, name).map(|c| self.resolve_coords(&c))
    }
    fn int(ctx: &Context, name: &str) -> Option<i32> {
        match ctx.get(name) {
            Some(Arg::Int(v)) => Some(*v),
            _ => None,
        }
    }
    // ---- entities -------------------------------------------------------

    /// The name of the player the game acts for: a guest's own while their
    /// command or action runs (`Player.getName`).
    pub(super) fn acting_player_name(&self) -> &str {
        self.lan_acting_name.as_deref().unwrap_or(PLAYER_NAME)
    }
    /// Entity.getDisplayName.
    pub(super) fn target_name(&self, t: Target) -> Text {
        match t {
            Target::Player => {
                let name = self.acting_player_name();
                if let Some(uuid) = self.lan_acting_uuid {
                    return self.player_text(name, uuid);
                }
                match self.score.board.players_team(name) {
                    // PlayerTeam.formatNameForTeam.
                    Some(team) => team.formatted_name(Text::literal(name)),
                    None => Text::literal(name),
                }
            }
            Target::Guest(conn) => match self.command_guest(conn) {
                Some(g) => self.player_text(&g.name, g.uuid),
                None => Text::empty(),
            },
            // ItemEntity.getName: its CustomName, else the stack's item name
            // (`getItemName`: `minecraft:item_name`, else the item's own
            // description). An authored `item_name` keeps its component; a
            // default carries its translation key, with no baked-in literal
            // in one language, so each reader's language resolves it.
            Target::Item(id) => {
                if let Some(c) = self.persist_raw(id).and_then(|r| r.get("CustomName")) {
                    return horizon_client::scoreboard::comp_text(
                        &horizon_client::scoreboard::tag_to_json(c),
                    );
                }
                let stack = self.dropped.iter().find(|i| i.id == id).map(|i| &i.stack);
                match stack.and_then(|s| s.item_name_text()) {
                    Some(name) => name,
                    None => {
                        // A missing stack is vanilla's `ItemStack.EMPTY`:
                        // the air item's name.
                        let item = stack.map_or("minecraft:air", |s| &*s.item);
                        Text::translate(&self.item_description_key(item), &[])
                    }
                }
            }
            // FallingBlockEntity.getTypeName: `entity.minecraft.falling_block_type`
            // with the block's name.
            Target::Falling(id) => {
                let custom = self
                    .falling
                    .iter()
                    .find(|f| f.id == id)
                    .and_then(|f| f.saved.as_ref())
                    .and_then(|saved| saved.1.get("CustomName"))
                    .or_else(|| self.persist_raw(id).and_then(|r| r.get("CustomName")));
                if let Some(c) = custom {
                    return horizon_client::scoreboard::comp_text(
                        &horizon_client::scoreboard::tag_to_json(c),
                    );
                }
                let block = self
                    .falling
                    .iter()
                    .find(|f| f.id == id)
                    .map(|f| self.res.facts().get(f.state).name.replace(':', "."))
                    .unwrap_or_default();
                let block = Text::translate(&format!("block.{block}"), &[]);
                Text::translate("entity.minecraft.falling_block_type", &[block])
            }
            Target::Mob(id) => self.mob_command_name(id),
            // `Entity.getName`: the name the stand has now. A name tag changes
            // it after the stand's compound was loaded. Until then the loaded
            // component answers: the live text has its `§` codes resolved, and
            // `Component.getString` keeps them.
            Target::Stand(id) => {
                let live = self
                    .armor_stands
                    .iter()
                    .find(|a| a.id == id)
                    .and_then(|a| a.custom_name.as_ref());
                let loaded = self.persist_raw(id).and_then(|r| r.get("CustomName"));
                match (live, loaded) {
                    (Some(name), Some(c)) if horizon_client::entity_nbt::name_text(c) == *name => {
                        horizon_client::scoreboard::comp_text(
                            &horizon_client::scoreboard::tag_to_json(c),
                        )
                    }
                    (Some(name), _) => name.clone(),
                    (None, _) => Text::translate("entity.minecraft.armor_stand", &[]),
                }
            }
            Target::Dragon(id) => self.dragon_command_name(id),
            Target::General(id) => self
                .general_row(id)
                .and_then(|row| row.custom_name.clone())
                .unwrap_or_else(|| Text::translate(&entity_name_key(&self.target_type(t)), &[])),
            other => {
                // Entity.getDisplayName: the CustomName component, else the type.
                // An ominous item spawner keeps its compound in its own `raw`.
                let custom = super::native_entities::target_id(other)
                    .and_then(|id| {
                        self.persist_raw(id).or_else(|| {
                            self.ominous_spawners
                                .iter()
                                .find(|s| s.id == id)
                                .and_then(|s| s.raw.as_deref())
                        })
                    })
                    .and_then(|r| r.get("CustomName"));
                if let Some(c) = custom {
                    return horizon_client::scoreboard::comp_text(
                        &horizon_client::scoreboard::tag_to_json(c),
                    );
                }
                let ty = self.target_type(other);
                Text::translate(&format!("entity.{}", ty.replace(':', ".")), &[])
            }
        }
    }
    // ---- dispatch -------------------------------------------------------

    /// `inline(never)`: the match's frame is tens of kilobytes, too big to be part of a
    /// recursion (`run_leaf` calls `function` without it).
    #[inline(never)]
    fn execute_command(&mut self, id: &str, ctx: &Context) -> R<i32> {
        match id {
            "native_mod_command" => self.run_native_command(ctx.clone()),
            "help" => self.cmd_help(ctx),
            "gamemode" => self.cmd_gamemode(ctx),
            "defaultgamemode" => {
                let Some(Arg::GameMode(m)) = ctx.get("gamemode") else {
                    return Ok(0);
                };
                let count = self.set_default_game_mode_counting(match m {
                    horizon_client::command::args::GameMode::Survival => 0,
                    horizon_client::command::args::GameMode::Creative => 1,
                    horizon_client::command::args::GameMode::Adventure => 2,
                    horizon_client::command::args::GameMode::Spectator => 3,
                });
                self.feedback(Text::translate(
                    "commands.defaultgamemode.success",
                    &[Text::translate(&format!("gameMode.{}", m.name()), &[])],
                ));
                Ok(count)
            }
            "give" => self.cmd_give(ctx),
            "teleport.location"
            | "teleport.destination"
            | "teleport.targets.location"
            | "teleport.targets.destination" => self.cmd_teleport(id, ctx),
            id if id.starts_with("time.") => self.cmd_time(id, ctx),
            id if id.starts_with("raid.") => self.cmd_raid(id, ctx),
            "weather" => self.cmd_weather(ctx),
            "kill" => self.cmd_kill(ctx),
            "summon" => self.cmd_summon(ctx),
            "effect.give" => self.cmd_effect_give(ctx),
            "effect.clear" => self.cmd_effect_clear(ctx),
            "enchant" => self.cmd_enchant(ctx),
            "tellraw" => self.cmd_tellraw(ctx),
            "title" => self.cmd_title(ctx),
            "setblock" => self.cmd_setblock(ctx),
            "fill" => self.cmd_fill(ctx),
            "clone" => self.cmd_clone(ctx),
            "experience" => self.cmd_experience(ctx),
            "advancement" => self.cmd_advancement(ctx),
            "gamerule" => self.cmd_gamerule(ctx),
            "difficulty" => self.cmd_difficulty(ctx),
            "tps" => self.cmd_tps(),
            "mspt" => self.cmd_mspt(),
            "seed" => {
                let seed = self.level.seed.to_string();
                let value = Text::copyable(seed);
                self.feedback_unbroadcast(Text::translate("commands.seed.success", &[value]));
                Ok(self.level.seed as i32)
            }
            "spawnpoint" => self.cmd_spawnpoint(ctx),
            "setworldspawn" => self.cmd_setworldspawn(ctx),
            "clear" => self.cmd_clear(ctx),
            "item" => self.cmd_item(ctx),
            "item.modify" => self.cmd_item_modify(ctx),
            "spectate" => self.cmd_spectate(ctx),
            id if id.starts_with("waypoint.") => self.cmd_waypoint(id, ctx),
            id if id.starts_with("dialog.") => self.cmd_dialog(id, ctx),
            id if id.starts_with("posteffect.") => self.cmd_posteffect(id, ctx),
            "kick" => self.cmd_kick(ctx),
            "op" | "deop" | "ban" | "pardon" => self.cmd_profiles(id, ctx),
            "ban-ip" | "pardon-ip" => self.cmd_ip_bans(id, ctx),
            id if id.starts_with("banlist") => self.cmd_banlist(id),
            id if id.starts_with("whitelist.") => self.cmd_whitelist(id, ctx),
            "setidletimeout" => self.cmd_setidle_timeout(ctx),
            "stop" => self.cmd_stop(),
            "restart" => self.cmd_restart(ctx),
            "save-all" => self.cmd_save_all(),
            "save-off" | "save-on" => self.cmd_auto_save(id == "save-on"),
            "transfer" => self.cmd_transfer(ctx),
            "fetchprofile" => self.cmd_fetchprofile(ctx),
            "publish" => self.cmd_publish(ctx),
            "unpublish" => self.cmd_unpublish(),
            id if id.starts_with("anticheat.") => self.cmd_anticheat(id, ctx),
            id if id.starts_with("antidupe.") => self.cmd_provenance(id, ctx),
            id if id.starts_with("modprofile.") => self.cmd_modprofile(id),
            "debug" => self.cmd_debug(ctx),
            "jfr" => self.cmd_jfr(ctx),
            "perf.start" | "perf.stop" => self.cmd_perf(id),
            "version" => self.cmd_version(),
            id if id.starts_with("test.") => self.cmd_test(id, ctx),
            "compute" => self.cmd_compute(ctx),
            "place" => self.cmd_place(ctx),
            "place.feature" | "place.jigsaw" | "place.structure" => {
                self.cmd_place_generated(id, ctx)
            }
            "recipe.give" | "recipe.take" => self.cmd_recipe(id, ctx),
            "damage" => self.cmd_damage(ctx),
            "rotate" => self.cmd_rotate(ctx),
            "swing" => self.cmd_swing(ctx),
            "playsound" => self.cmd_playsound(ctx),
            "stopsound" => self.cmd_stopsound(ctx),
            "particle" => self.cmd_particle(ctx),
            id if id.starts_with("attribute.") => {
                let result = self.cmd_attribute(id, ctx);
                // AttributeInstance.setDirty: the entity reacts when it ticks.
                if result.is_ok()
                    && matches!(ctx.get("attribute"), Some(Arg::Resource(a)) if a == "minecraft:waypoint_transmit_range")
                    && !id.ends_with("get")
                    && let Ok(t) = self.entities(ctx, "target", false)
                {
                    let target = self.waypoint_target(t[0]);
                    self.cmds.waypoint_dirty.push(target);
                }
                result
            }
            "ride.mount" | "ride.dismount" => self.cmd_ride(id, ctx),
            "spreadplayers" => self.cmd_spreadplayers(ctx),
            id if id.starts_with("forceload.") => self.cmd_forceload(id, ctx),
            id if id.starts_with("pregen.") => self.cmd_pregen(id, ctx),
            "fillbiome" => self.cmd_fillbiome(ctx),
            id if id.starts_with("worldborder.") => self.cmd_worldborder(id, ctx),
            id if id.starts_with("loot.") => self.cmd_loot(id, ctx),
            "teammsg" => self.cmd_teammsg(ctx),
            id if id.starts_with("stopwatch.") => self.cmd_stopwatch(id, ctx),
            id if id.starts_with("tick.") => self.cmd_tick(id, ctx),
            id if id.starts_with("random.") => self.cmd_random(id, ctx),
            "function" => self.cmd_function(ctx),
            "return.value" | "return.fail" => self.cmd_return(id, ctx),
            "schedule.function" | "schedule.clear" => self.cmd_schedule(id, ctx),
            "reload" => self.cmd_reload(),
            id if id.starts_with("datapack.") => self.cmd_datapack(id, ctx),
            id if id.starts_with("bossbar.") => self.cmd_bossbar(id, ctx),
            id if id.starts_with("data.") => self.cmd_data(id, ctx),
            id if id.starts_with("tag.") => self.cmd_tag(id, ctx),
            id if id.starts_with("scoreboard.")
                || id.starts_with("team.")
                || id.starts_with("trigger") =>
            {
                self.cmd_scoreboard(id, ctx)
            }
            "locate.structure" | "locate.biome" => self.cmd_locate(id, ctx),
            "locate.poi" => self.cmd_locate_poi(ctx),
            "warden_spawn_tracker.clear" | "warden_spawn_tracker.set" => {
                let level = Self::int(ctx, "warning_level");
                self.cmd_warden_spawn_tracker(level)
            }
            "serverpack.push" | "serverpack.pop" => self.cmd_serverpack(id, ctx),
            "spawn_armor_trims.all" | "spawn_armor_trims.pattern" => {
                self.cmd_spawn_armor_trims(id, ctx)
            }
            "say" | "me" | "msg" => self.cmd_say(id, ctx),
            "list" => self.cmd_list(ctx),
            _ => Err(err("command.failed", &[])),
        }
    }
    fn cmd_help(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::help::help(self, ctx)
    }
    #[allow(dead_code)]
    pub(super) fn set_game_mode(&mut self, mode: GameMode) -> bool {
        self.set_game_mode_because(mode, "unknown")
    }
    /// `set_game_mode` that tells `player_game_mode_cause` why (`command`, `switcher`, `plugin`,
    /// `hardcore_death` or `unknown`) once the change is applied.
    pub(super) fn set_game_mode_because(&mut self, mut mode: GameMode, cause: &str) -> bool {
        if self.mode == mode {
            return false;
        }
        // A server player's change is heard by the mods first, who may keep or redirect it.
        if let Some(uuid) = self.lan_acting_uuid {
            let name = self.acting_player_name().to_owned();
            let mut cancel = false;
            self.native_player_game_mode_changed(uuid, &name, self.mode, &mut mode, &mut cancel);
            if cancel || self.mode == mode {
                return false;
            }
        }
        let from = self.mode;
        self.set_mode(mode);
        if let Some(uuid) = self.lan_acting_uuid {
            let name = self.acting_player_name().to_owned();
            self.native_player_game_mode_cause(mod_api::__private::PlayerGameModeCauseCall {
                player: uuid,
                name: &name,
                from,
                to: mode,
                cause,
            });
        }
        true
    }
    fn cmd_gamemode(&mut self, ctx: &Context) -> R<i32> {
        let Some(Arg::GameMode(mode)) = ctx.get("gamemode").cloned() else {
            return Ok(0);
        };
        let targets = if ctx.get("target").is_some() {
            self.entities(ctx, "target", true)?
        } else {
            vec![self.implied(true)?]
        };
        let mut count = 0;
        for t in targets {
            let mode_name = Text::translate(&format!("gameMode.{}", mode.name()), &[]);
            // GameModeCommand.logGamemodeChange: the source's own entity.
            let own = self.source_entity() == Some(t);
            let told = !own
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
            let changed = self.for_player(t, |g| {
                if !g.set_game_mode_because(mode, "command") {
                    return false;
                }
                if told {
                    g.system_message(Text::translate(
                        "gameMode.changed",
                        std::slice::from_ref(&mode_name),
                    ));
                }
                true
            });
            if changed != Some(true) {
                continue;
            }
            count += 1;
            if own {
                self.feedback(Text::translate(
                    "commands.gamemode.success.self",
                    &[mode_name],
                ));
            } else {
                self.feedback(Text::translate(
                    "commands.gamemode.success.other",
                    &[self.target_name(t), mode_name],
                ));
            }
        }
        Ok(count)
    }
    /// `TimeCommand.getDefaultClock`: explicit registered clocks and dimension defaults are
    /// separate; built-in timelines and markers belong only to Overworld.
    fn cmd_time(&mut self, id: &str, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::time::time(self, id, ctx)
    }
    fn cmd_weather(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::weather::weather(self, ctx)
    }
}

include!("selector.rs");
include!("item_cmds.rs");
include!("teleport.rs");
include!("entity_cmds.rs");
include!("block_cmds.rs");
include!("player_state.rs");
include!("locate.rs");
include!("chat_cmds.rs");

/// Split at a separator outside brackets, braces and quotes.
fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut escaped, mut start) = (0i32, None::<char>, false, 0);
    for (i, ch) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// BlockPredicateArgument test, against the registry and the block tags:
/// a `#tag` is looked up by its path in `tags[0]`, then by its whole id in
/// `tags[1]` (as `Game::block_matches` reads them).
pub(super) fn block_input_matches(
    registry: &horizon_world::registry::BlockRegistry,
    tags: [&std::collections::HashMap<String, std::collections::HashSet<String>>; 2],
    b: &BlockInput,
    state: BlockStateId,
) -> bool {
    let Some(s) = registry.state(state) else {
        return false;
    };
    let name_ok = if b.tag {
        let tag = b.id.trim_start_matches("minecraft:");
        tags[0]
            .get(tag)
            .or_else(|| tags[1].get(&b.id))
            .is_some_and(|set| {
                set.contains(&s.name) || set.contains(s.name.trim_start_matches("minecraft:"))
            })
    } else {
        s.name == b.id
    };
    name_ok
        && b.properties
            .iter()
            .all(|(k, v)| s.properties.get(k) == Some(v))
}

/// The names `native_difficulty_changed` hears for a change from `from` to
/// `to`: the four difficulties of `options.difficulty.*`, the index kept in
/// range as the command and the options keep it.
fn difficulty_names(from: u8, to: u8) -> (&'static str, &'static str) {
    (
        DIFFICULTIES[usize::from(from) & 3],
        DIFFICULTIES[usize::from(to) & 3],
    )
}

#[cfg(test)]
mod clone_writes_tests;
#[cfg(test)]
mod untranslated_item_name_tests;

#[cfg(test)]
mod air_filter_tests;
#[cfg(test)]
mod enchant_player_tests;
#[cfg(test)]
mod fishing_bobber_selector_tests;
#[cfg(test)]
mod teleport_pitch_tests;

#[cfg(test)]
mod difficulty_tests {
    use super::difficulty_names;

    #[test]
    fn a_difficulty_change_names_both_ends() {
        assert_eq!(difficulty_names(0, 3), ("peaceful", "hard"));
        assert_eq!(difficulty_names(2, 1), ("normal", "easy"));
        // The four difficulties are the only indexes the command and the
        // options keep; an index outside them still names one.
        assert_eq!(difficulty_names(7, 4), ("hard", "peaceful"));
    }
}

#[cfg(test)]
#[path = "summon_item_orb_tests.rs"]
mod summon_item_orb_tests;

#[cfg(test)]
#[path = "summon_lightning_tests.rs"]
mod summon_lightning_tests;

#[cfg(test)]
mod summon_tests {
    #[test]
    fn a_summoned_entity_is_named_from_its_own_namespace() {
        use super::entity_name_key;
        assert_eq!(
            entity_name_key("minecraft:snowball"),
            "entity.minecraft.snowball"
        );
        assert_eq!(entity_name_key("ruby:bolt"), "entity.ruby.bolt");
        assert_eq!(entity_name_key("ruby:spell/bolt"), "entity.ruby.spell.bolt");
    }
}

#[cfg(test)]
mod look_at_tests {
    use super::Target;
    use super::targets::non_player_entity_id;

    #[test]
    fn look_at_entity_form_names_any_entity_by_its_id() {
        for t in [
            Target::Mob(7),
            Target::Item(7),
            Target::Orb(7),
            Target::Projectile(7),
            Target::Boat(7),
            Target::Cart(7),
            Target::Crystal(7),
            Target::Dragon(7),
            Target::Tnt(7),
            Target::Cushion(7),
            Target::Falling(7),
            Target::Rocket(7),
            Target::Trident(7),
            Target::Spawner(7),
            Target::Cloud(7),
        ] {
            assert_eq!(non_player_entity_id(t), Some(7), "{t:?}");
        }
        // Players are the hub's to name; a dragon part's id is no entity id.
        assert_eq!(non_player_entity_id(Target::Player), None);
        assert_eq!(non_player_entity_id(Target::Guest(3)), None);
        assert_eq!(non_player_entity_id(Target::Mob(u32::MAX - 4096)), None);
    }
}

#[cfg(test)]
mod percent_f_tests {
    use super::percent_f;

    #[test]
    fn rounds_the_shortest_decimal_half_up_like_java() {
        // WorldBorderCommand: "%.1f" distance, "%.2f" buffer, "%.0f" size.
        assert_eq!(percent_f(10.35, 1), "10.4");
        assert_eq!(percent_f(5.125, 2), "5.13");
        assert_eq!(percent_f(10.5, 0), "11");
        assert_eq!(percent_f(2.5, 0), "3");
        // TeleportCommand.formatDouble: "%f".
        assert_eq!(percent_f(0.1234565, 6), "0.123457");
        assert_eq!(percent_f(-1.005, 2), "-1.01");
        assert_eq!(percent_f(3.0, 2), "3.00");
    }
}

#[cfg(test)]
#[path = "teleport_mob_tests.rs"]
mod teleport_mob_tests;

#[cfg(test)]
#[path = "teleport_item_tests.rs"]
mod teleport_item_tests;

#[cfg(test)]
#[path = "teleport_level_tests.rs"]
mod teleport_level_tests;

#[cfg(test)]
#[path = "armor_stand_name_tests.rs"]
mod armor_stand_name_tests;
#[cfg(test)]
mod fake_travel_tests;
#[cfg(test)]
mod selector_bounds_tests;
#[cfg(test)]
mod teleport_player_tests;
#[cfg(test)]
mod teleport_rider_tests;

#[cfg(test)]
mod effective_presence_tests;
#[cfg(test)]
mod fill_note_instrument_tests;
#[cfg(test)]
mod forced_respawn_tests;
#[cfg(test)]
mod global_selector_order_tests;
#[cfg(test)]
mod item_damage_range_tests;
#[cfg(test)]
#[path = "incoming_tests/knot_identity.rs"]
mod knot_identity_tests;
#[cfg(test)]
#[path = "local_coordinate_command_tests.rs"]
mod local_coordinate_command_tests;
#[cfg(test)]
mod query_feedback_tests;
#[cfg(test)]
#[path = "incoming_tests/ride.rs"]
mod ride_tests;
#[cfg(test)]
#[path = "vehicle_kill_tests.rs"]
mod vehicle_kill_tests;

#[cfg(test)]
mod mob_display_name_tests;

#[cfg(test)]
mod spreadplayers_teams_tests;

#[cfg(test)]
#[path = "item_count_predicate_tests.rs"]
mod item_count_predicate_tests;

#[cfg(test)]
mod fetchprofile_avatar_tests;

#[cfg(test)]
mod random_order_tests;
