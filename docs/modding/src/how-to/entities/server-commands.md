# Typed server commands

Register each server usage with `register_commands` and `Command`. The
`run_mod_command` event carries a `CommandInvocation`,
not a raw line to split. Match its `literals` to your command path, then read named
values through `command.argument(name)` and `CommandArgumentValue`. An integer is
already an `i32`; a player argument is a live `PlayerRef`, not selector text.
Return `Flow::Cancel` when your listener handles the command.

The server asks for commands when it builds the session command tree: at world open before
functions compile, and again on every `/reload` and data pack change. No player or network hub
needs to exist yet. Register the complete current set on each call. Plain function lines and
substituted macro lines are checked against this session tree; commands no longer registered
are refused when functions next load. Starting the hub reuses the session registration rather
than asking again.

Literal words use ASCII letters, digits, `_` and `-`, matched with their case as Brigadier's
(`cu callItemClear`). Only the first word may additionally begin with one `/`: register
`/set <x:word>` and type `//set stone` in chat.
The command's literals retain `/set`. A slash alone, repeated leading slashes and
slashes in later literal words are refused.

The server parses and checks permissions before resolving arguments or calling a
listener. Omitted optional arguments are absent, including an omitted optional
player: they do not silently select the source player. `player` selects exactly one
online player, `players` one or more online players, `entity` exactly one entity,
and `entities` one or more entities. Missing or too-large selections produce
vanilla feedback without calling the listener. Word and greedy text arguments
are strings, numbers are finite doubles, booleans are typed, and item arguments
are component-bearing stacks of one item. `mod_id` takes a loaded package id and
delivers it as a string (NeoForge's `ModIdArgument`). `resource:<registry>`, such as
`<kind:resource:minecraft:entity_type>`, takes an id that registry holds, static or
from a data pack, and delivers `CommandArgumentValue::Id`; any other id is refused
with vanilla's `argument.resource.not_found` before a listener runs. Clients see it
as vanilla's `minecraft:resource_key`, so unmodded clients complete it too.
`resource_or_tag:<registry>`, such as
`<biome:resource_or_tag:minecraft:worldgen/biome>`, takes either an entry id or a
`#tag` of that registry, sent as vanilla's `minecraft:resource_or_tag_key` so chat
completes both, and delivers `CommandArgumentValue::ResourceOrTag { tag, id }` (`id`
without the leading `#`). As in vanilla's key-only form, neither the id nor the tag
is checked against the registry when parsed, while malformed identifiers are refused. The registry
must be a `namespace:path` resource location of at most 256 bytes, and the server takes at
most 256 distinct registries; a usage past either is left out, with the reason in the log. Block positions are resolved and floored
from the source's world, relative or local coordinates without loading chunks.

`id` is a free identifier: vanilla's `minecraft:resource_location` argument, lowercase letters,
digits and `_ - . : /`, canonicalised to `namespace:path` with `minecraft` when the namespace is
left out, and checked against no registry. `Command::new("map fullrender <world:id>")` takes
`minecraft:overworld`, `mymod:custom` and `overworld` (delivered as `minecraft:overworld`), and
refuses an upper-case token or a second colon. The value arrives as a plain string. It offers no
list of its own, so its node declares `minecraft:ask_server`: the client, modded or not, asks the
server for the completions, as it does for a mod argument type. The identifiers are yours to
supply in `tab_complete`, which receives the command, the replaced byte range and the suggestions
the server computed, and may add to or filter them, matching its own command path and the
argument's position.

Positions, rotations, dimensions and compound tags have their own kinds, each sent to clients
as vanilla's parser so `~`, `^` and the dimension list complete as in a vanilla command:

| Kind | Vanilla parser | `CommandArgumentValue` |
|---|---|---|
| `vec3` | `minecraft:vec3`, whole `x` and `z` centred on the block | `Vec3([f64; 3])` |
| `vec3_uncentered` | `minecraft:vec3`, coordinates as written | `Vec3([f64; 3])` |
| `vec2` | `minecraft:vec2`, absolute `x` and `z` written without a decimal point are centred on the block (`5` becomes `5.5`; `5.0` and `~5` are unchanged) | `Vec2([f64; 2])` |
| `vec2_uncentered` | `minecraft:vec2`, coordinates as written | `Vec2([f64; 2])` |
| `column_pos` | `minecraft:column_pos` | `ColumnPos([i32; 2])`, floored |
| `rotation` | `minecraft:rotation` | `Rotation([f32; 2])`, yaw then pitch |
| `dimension` | `minecraft:dimension` | `Dimension(LevelRef)` |
| `nbt` | `minecraft:nbt_compound_tag` | `Nbt(Compound)` |
| `player_name` | `minecraft:game_profile`, completed from the online players | `String` (the typed name, online or not; a selector is refused) |

`~` resolves against the command source's position for every positional kind; `^` also resolves
against its rotation for `block_pos`, `vec3` and `vec3_uncentered`, while `vec2`, `vec2_uncentered`
and `column_pos` accept only `~`. A
`dimension` the world has not loaded is refused with `argument.dimension.invalid` before a
listener runs. A `vec3` and a `vec3_uncentered` (or `vec2` and `vec2_uncentered`) cannot share a position in one command's
usages, as they look the same to a client.
A player's source is their position and rotation. The console has no source
entity and uses the Overworld spawn's block corner with zero rotation, so `@s`
cannot resolve there. Every source receives the same owned data, on native and wasm.

`event.source` is a non-exhaustive `CommandSource`: `Player { player, .. }`,
`Console { .. }`, `CommandBlock { position, level, .. }`,
`CommandBlockMinecart { entity, .. }` or `Function { id, .. }`.
`source.permission()` returns the effective `PermissionLevel`: functions use
function permission; blocks and carts use game-master permission. `execute as`,
`at` and `in` change argument resolution, not the origin. `command.dimension` and
`command.position` are where the command executes after `execute in`, `at` or
`positioned`; the console executes in the Overworld at its spawn corner.

Two reads work in a command and elsewhere on the server. `player.profile(host)` returns
the player's `GameProfile`: UUID, name and login properties such as the signed `textures`
skin (empty for an offline-mode player). `host.advancement(&id)` returns a loaded
`AdvancementInfo`: its parent, display (title, description, icon stack with its components, frame and
flags), criterion names and requirements, from the set the last `/reload` built. Feedback through
`host.commands().feedback` honours the underlying source's silence and track-output.

## Run a command as a player

`player.entity().run_command_with_output(host, line, level)` runs a command as that
player, from their position and rotation, with `@s` selecting them. Pass
`PermissionLevel::from_level(i32::from(player.permission_level(host)?))` to use
the player's own permission level. The supplied level is taken as given, so a mod
can also choose a different level explicitly. A leading slash is allowed.

The returned `CommandResult` has `success` (the same bool as `run_command`) and
`feedback`: the success and failure lines received by the source, in order, as
plain text. The player still receives those lines in chat, and operator
notifications follow the normal rules. Feedback silenced by the source or game
rules is absent. Other entities use a silent source and return no lines; a stale,
removed or unavailable entity returns `success: false` and no lines. Teleports to
another level still happen at the next tick's start. Native and wasm mods use the
same method and runner. `run_command(host, line, level)` keeps its bool return, and
`run_command_silent(host, line, level)` runs the same command with a suppressed
source (`withSuppressedOutput`) so neither the player nor operators receive command
feedback or failures while explicit command effects (such as `/say`) still run.

## Entity and player selectors

Side: server. Register `Command::new("heal <targets:players>")` to receive
`CommandArgumentValue::Players(Vec<PlayerRef>)`: `/heal @a` calls the listener once
with all selected online players, not once per player. The other selector kinds
deliver `Player(PlayerRef)`, `Entity(EntityRef)` and `Entities(Vec<EntityRef>)`.
For example, `<target:entity>` accepts
`@e[type=minecraft:cow,limit=1,sort=nearest]`. The shared vanilla selector parser
and resolver use the command source's position and selector permission, preserving
selection order (including `sort=nearest`, `sort=furthest` and `sort=random`).
The client's command tree carries the matching single/multiple and players-only
flags and offers the normal player-name and selector completions.

Empty selections report `argument.entity.notfound.player` or
`argument.entity.notfound.entity`; multiple-result selectors passed to a single
argument report `argument.player.toomany` or `argument.entity.toomany`.
A source without selector permission receives
`argument.entity.selector.not_allowed` before resolution. Plain online player
names do not require selector permission.

In a multi-entity selection, an entity that cannot resolve to an `EntityRef` is
left out. If none remain, or a single target cannot resolve, the command reports `argument.entity.notfound.entity`. There is no
entity-type exclusion: leash knots, item frames, paintings and tridents
are delivered when resolvable. Dragon parts
are not selector members in vanilla and are never delivered by these arguments.
Temporarily held-out or removed entities cannot be delivered. An unbounded
selector can reach other loaded dimensions; handle lookup uses the entity's own
dimension. Lists are bounded only by the wire frame limits, on native and wasm;
there is no extra count cap. A very large `@e` is the caller's cost.

## Custom argument types

Register a value kind once from `Hooks::register`, then use its namespaced id as an
argument's kind:

```rust,ignore
use mod_api::{
    Command, CommandArgumentError, CommandArgumentKind, CommandArgumentType, CommandSender,
    CommandSuggestion, Hooks, RegisterCommandsEvent, Registrar, RegistrationContext, ServerHost,
    Text,
};

struct Machine;

impl CommandArgumentType for Machine {
    fn kind(&self) -> CommandArgumentKind {
        CommandArgumentKind::Word
    }

    fn parse(&self, input: &str) -> Result<String, CommandArgumentError> {
        match input {
            "press" | "furnace" => Ok(input.to_owned()),
            _ => Err(CommandArgumentError::new(Text::translate(
                "example.commands.machine.unknown",
                vec![Text::literal(input)],
            ))),
        }
    }

    fn suggest(
        &self,
        sender: Option<&CommandSender>,
        prefix: &str,
    ) -> Vec<CommandSuggestion> {
        let _ = sender;
        ["press", "furnace"]
            .into_iter()
            .filter(|machine| machine.starts_with(prefix))
            .map(CommandSuggestion::new)
            .collect()
    }
}

#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.register_command_argument("machine", Machine);
    }

    fn register_commands(&self, _: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event
            .commands
            .push(Command::new("machine use <machine:mymod:machine>"));
    }
}
```

The server parses the argument with `parse` before calling `run_mod_command`; a
rejected value shows the returned `Text` and no listener runs. A valid value arrives
as `CommandArgumentValue::Custom { kind, value }`, where `kind` is `mymod:machine`
and `value` is the canonical text `parse` returned. `suggest` is asked for the
completions while the player types, with the sender: a provider that completes names
from a mod's own registry returns only the entries that sender may use, keyed by its
UUID and compared with `sender.permission()`. The game keeps the answer as it comes
and does not filter it, so a provider that ignores the sender offers everything to
everyone. `sender` is `None` when no player asks: the console, and a client
completing its own client commands before its own profile is known.

For a fixed set of words, register `ChoiceArgument` (NeoForge's `EnumArgument`)
instead of writing a type: `r.register_command_argument("mode",
ChoiceArgument::new(["low", "high"]))`. It refuses other words, listing the valid
ones, and completes the choices that start with the typed text.

`CommandArgumentKind::Word` takes one word of ASCII letters, digits and `_ - . +`; the
word ends at the first other character, a space included. For a vanilla identifier containing `:`
or `/`, return `CommandArgumentKind::Id`, which uses vanilla's `minecraft:resource_location`
reader (stopping at the first invalid character, passing the original spelling to `parse`, and
allowing more arguments to follow). For arbitrary text with spaces, use `Greedy`, which takes the
rest of the line, or the `token:` form of a `Word` type:
`<who:token:mymod:account>` reads the registered type `mymod:account` as every character up to the
next space and lets more arguments follow (`eco give * 5`, `eco give ** 5`, an id such as
`mod:acct/1`). A token is never empty and takes no quotes; a vanilla client that does not know
the type parses it as a word and may show a `*` in red, while the server takes it as written.
`suggest` receives that text as typed so far: one word, identifier or token, or the whole tail of the line
up to the cursor. Players whose client does not know
the type parse and complete the command: the server sends the argument as a Brigadier string
of that shape — or, for an `Id` type, as vanilla's `minecraft:resource_location` — with
`minecraft:ask_server`, and their chat asks the server for the suggestions.

The namespaced id is in the registering mod's namespace; an id registered twice, a
name in another namespace or an empty name refuses the mods at startup, naming the
mod. A client mod registers client command argument types the same way; they are
available to `register_client_commands`. A client command usage's `level` is checked
against the local player's permission level (singleplayer owner level on a local
world, server-sent permission elsewhere): usages above that level are withheld from
both completion and execution.

A client command runs in the `command` hook, on the client. Its arguments are already parsed by
the chat box's tree, and `host.client_session().client_command_invocation(event.command)` gives
them back as a `CommandInvocation` with the same named, typed values a server command gets:
the literal path, the arguments, the player's dimension, position and rotation, and the local
player. It returns `None` unless the line is an executable client mod command, and for an
argument the client cannot resolve: an entity selector that does not select the local player,
a dimension other than the one shown, or a kind no client command uses.

```rust,ignore
fn command(&self, host: &mut dyn ClientHost, event: &mut CommandEvent<'_>) -> Flow {
    let Some(invocation) = host.client_session().client_command_invocation(event.command) else {
        return Flow::Continue;
    };
    if invocation.literals.first().map(String::as_str) != Some("marker") {
        return Flow::Continue;
    }
    // The client's own copy of the level: reads only, no chunk is loaded for them.
    let dimension = host.dimension();
    if let Some(level) = host.level(dimension) {
        let _state = level.block_state(host, [0, 64, 0]);
    }
    Flow::Cancel
}
```

The client does not own the world, so it never writes blocks directly, in single player too:
the world runs on a server thread. Change it through the server (`host.send_chat("/setblock ...")`,
or a command your mod registered with `register_commands`) or by acting as the player
(`host.click_mapping("key.use")` after `host.set_local_rotation` and `host.select_hotbar_slot`,
`host.set_mapping_down`, or a click on the local menu's handle). The server checks reach,
permissions and the block rules as it does for the player's own clicks.

### Completing one token of a greedy text

A `Greedy` argument holds free text, and the tokens in it are yours to split. A completion
replaces all of that text by default, so `suggest` names the token it completes with
`CommandSuggestion::replacing_from`, a byte offset into the prefix:

```rust,ignore
// `//replace 50%stone,50%dirt st` completes only the block being typed.
fn suggest(&self, _: Option<&CommandSender>, prefix: &str) -> Vec<CommandSuggestion> {
    let start = prefix.rfind(' ').map_or(0, |space| space + 1);
    ["stone", "dirt"]
        .into_iter()
        .filter(|block| block.starts_with(&prefix[start..]))
        .map(|block| CommandSuggestion::new(block).replacing_from(start))
        .collect()
}
```

The offset reaches the player's client as the suggestion's range, so vanilla clients replace
the same token in place and keep the text in front of it. An offset past the prefix, or inside
a character, refuses that suggestion: the reason is logged with the type's id, the other
suggestions stay, and nothing panics.

A greedy `text` argument is the last one: no word may follow it, and a usage that puts one
after it is left out, with the reason in the log. Such a usage is written with the free text
last and the mod splitting what it needs from that text: `//undo <text>` for
`//undo 1 <player>`, `/music <text>` for `/music volume 20 30`, `/corecarol <text>` for
`/corecarol skip now`. Vanilla has no reachable node after a greedy argument either, so a
trailing word would never be matched there.

`player_command` provides player-only pre-execution cancellation (NeoForge's `CommandEvent`), including vanilla commands.

When the usages a mod registers change at runtime, call
`host.commands().refresh_commands()` on the server. At the start of the next
server tick, every mod is asked to register again. The server rebuilds the typed
command dispatcher and sends each player's tree after `player_commands_sent`
filters it, as vanilla does after `/reload`. Repeated requests before that tick
coalesce; without a world open to players, nothing is rebuilt.

## Who sees a usage

A usage's `level` gates its whole path, and the same test answers running, the tree
and the completions: a player below the level neither receives that literal in their
command tree nor is offered it, and typing the path is refused. A root with one
public usage keeps only the children the player may run, so `/warp` stays visible
while `/warp admin` is absent for a non-operator. An operator level change sends the
trees again (`/op`, `/deop`) and the completions follow from then on; a provider
whose answers depend on its own policy calls `host.commands().refresh_commands()`
after it changes them.

`Command::op(usage, level).denied_message("text")` sets a plain text for a player below
the command's lowest usage level: they get it in chat instead of vanilla's unknown-command answer, and it is only
shown when that player still types the command. The first usage of a root that sets a text
answers for the whole root; each usage's own level still decides who may run it, and a player who may run
some usage but not the one typed gets vanilla's answer. The text is
not styled and is not translated. Paper's `messages.no-permission` is the nearest equivalent.

`Command::alias("t")` registers the usage's words under a further root word too, the way
`plugin.yml` lists `aliases`. The alias runs, completes and is listed as any root is, and
`host.commands().command_info("t")` answers as the command, with `aliases` naming `t`. An alias a
vanilla command, another mod's root or an earlier alias already uses is left out with a warning.

`Command::secret_input()` marks a usage whose arguments are secret (an API key). A console,
remote console or control line of that root that fails is answered with a fixed line instead
of the parser's context, which would echo what was typed. Chat and player commands reach the mods
(`server_chat`, `player_command`) before the server logs, relays or records them, so a mod that
cancels the event keeps the text out of the log; what the mod itself logs or replies is its own.

`host.commands().run_console_command(line)` runs a line as the dedicated console does, including its own
commands (`restart`, `say`, `ban-ip`...), and returns the feedback as `run_command_with_output` does.

## Custom selector tokens

Side: server. Register a token such as `@allies` once from `Hooks::register` with
`r.register_entity_selector("allies", Allies)`, where `Allies` implements
`EntitySelectorType` (NeoForge's `EntitySelectorManager.register` and
`IEntitySelectorType`). `base` returns its `SelectorBase`: players only, a limit, a
`SelectorSort` and the translation key of its completion tooltip. `matches(host, source,
entity)` is asked for each candidate after the base selection and the `[...]` options,
before sorting and the limit. Return `false` to drop the candidate; a panic drops it too.

Every entity, entities, player and players argument then accepts `@allies[...]`, in
vanilla commands and mod commands alike, with the same options and selector permission
as `@e`. The parser reads the whole word after `@` before vanilla's letter, so `@allies`
is never `@a`, and an unregistered word still fails with
`argument.entity.selector.unknown`. A name that is empty, not lowercase letters, digits
and `_`, one of `p a r s e n`, or already registered by any mod refuses the mods at
startup. The base is evaluated once at registration; a panic or zero limit refuses
registration. Token names and tooltip keys must fit the protocol string boundary
(32767 ASCII bytes for names, 32767 UTF-16 units for tooltip keys). Horizon also
bounds the complete encoded metadata to 256 KiB and refuses the token that would exceed
that total by name, without changing earlier records. The payload's revision is 1; an
unsupported revision disables token metadata for that connection with one log line.

The server sends frozen token metadata alongside each command tree to connected Horizon
clients, including the single-player window. Their command parser and completion use the
server's names, tooltip keys, base limits and sort order, even without the server's mod
installed locally. This replaces the previous server's inventory at connection startup.
Vanilla clients do not receive this Horizon-specific metadata and can still send commands
containing the token without local completion.

## Console lines

`console_command` hears every line the dedicated console or an RCON client is about to run, without its slash and before the line is read: `source` is `console` or `rcon`, and a cancel runs nothing and prints nothing. It is the place to keep a secret out of the command path. A command a mod runs itself with `run_command_with_output` is not heard.
