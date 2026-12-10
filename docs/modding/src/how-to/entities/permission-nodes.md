# Permission nodes

A permission node is a named, typed question a server mod asks about a player's UUID, for example whether a
player may harvest a rare crop. Nodes are server-side only. Each node has a default answer, and that default
answers every query unless the server selects another handler. Nodes are separate from operator levels: a node
grant does not give a player an operator level, a node denial does not remove one, and vanilla's own commands
and checks do not consult nodes.

## Declaring nodes

Add each node in the `permission_gather_nodes` hook through its collector, `PermissionNodes::add(node, default)`.
Gathering runs once per logical server start, after operator levels load and before the server starts. There is
no late registration: a node added after that is refused.

- Identity is the node's case-sensitive dot-separated name plus its value type. Boolean, integer, string and
  text-component nodes are distinct nodes even under one name.
- Adding the same typed node twice is a registration error, and no partial service is published.
- A Boolean node's default is the operator level that grants it by default (`NodeDefault::Level`). Other types
  take a default value of their own type (`NodeDefault::Value`). A Boolean node declared with
  `NodeDefault::Nobody` is granted to no one by default, operators included (Bukkit's `default: false`): it
  answers `false` until a handler grants it. `Nobody` on a node of another type is refused with `WrongType`. A default is data, not a function: there is no
  mod-written resolver yet, so a policy that depends on the player or on contexts belongs in a handler.
- The built-in handler reads the player's operator level when the query runs: an online player's live level, else
  the dedicated server's operator list by UUID, else level 0. It ignores the contexts. A caller may leave out
  any context key; the service refuses only too many contexts or an empty or over-long key.
- A mod that needs a player's operator level, online or offline (a handler that grants by role or by level),
  reads it with `host.operator_level(uuid)`: an online player's live level, else the operator list's
  (`ops.json`, or a LAN or single-player world's operators), else 0. `player_permission_level` takes a
  connected player only.

## Handlers

Exactly one handler answers every node on a server. The built-in default handler answers from each node's
default. A mod can provide its own handler with `permission_gather_handler`, which pushes the handler's id. The server
then asks that mod through `permission_handler_query` for each query. The hook is called on the providing mod
alone (its `provider` argument): no other mod is called, so none sees the player's UUID or the contexts. No answer,
an answer from another mod or an answer of the wrong type is an error. Duplicate or empty handler ids are
registration errors, and the server then answers no permission query.

The dedicated server's `permission-handler` setting names the handler to use. With no setting (or `default`) the
default handler is used. An id no mod provided is logged by name and startup does not fail, but it is not the
default handler: a handler was configured and none could be selected, so no handler answers: every permission
query is refused, and so are command usages that ask a node (see "Commands that use a node"). A handler id is 1 to
128 bytes, and `default` is reserved.

A handler can answer independently of operator levels. Its failures are never a grant: an error, a trap or a
recursive query is an explicit `PermissionError`, and the protected action must treat it as a refusal. A handler
is synchronous: the server thread waits for its answer, so answer from what the mod already holds in memory, never
from disk or the network, and load or refresh that data outside the query. When a refresh changes an answer for
a player, call `player_resend_command_tree` for them: their tree and the node-hidden players they see follow. A
resend or a reload asked from inside an answer waits until the query ends. Integer,
string and component errors must not be read as a Boolean denial.

## Querying

| Call | Behavior |
|---|---|
| `permission_query(node, uuid, contexts)` | Returns `Result<PermissionValue, PermissionError>`: the node's typed value from the selected handler. |
| `permission_bool(player, &node)` | The same for a Boolean node and a connected player, as `Result<bool, PermissionError>`. |

`PermissionError` names each refusal: `NotInitialized` (a query before the server has gathered its nodes),
`Unregistered` (an unknown node, never an implicit registration), `DuplicateNode`, `DuplicateHandler`,
`WrongType`, `UnknownPlayer`, `HandlerFailed` (the selected handler failed, panicked or answered
`NotInitialized` or `Unregistered` itself, the permission setup failed, or `permission-handler` names a handler
no mod provides), `Recursive` (a handler that queries inside its own query fails both queries) and
`InvalidInput`. In `permission_handler_query`, `online` is whether the player is on this server; ask
`host.player(uuid)` for the handle. `default` is the `NodeDefault` the node was declared with, so a handler with no rule of its own for a node
can answer from it: a `Level` against the player's operator level, a `Value` as it is. A failed query changes nothing and grants nothing.

Queries keep no answer and write nothing. A node decision does not fire `permissions_changed`, and that hook
does not report node decisions. There are no wildcards, no hierarchy and no namespace ownership: a node name
means exactly what it spells.

Put the check at the server-side point where the action happens, and refuse the action on any error.

## Commands that use a node

A mod command path may declare a Boolean node: push `Command::op(usage, level).with_node(&node)` in
`register_node_commands`, where `level` is what a source with no player behind it must have (see 3 below;
`Command::new(usage)` is level 0). `register_commands` keeps its payload (a `Command` carries no node), so a mod built
before nodes that registers commands loads as before; both hooks fill one command tree. A usage with a node is
decided in this order:

1. The selected handler's answer for the player decides. The built-in handler (no `permission-handler`, or
   `default`) answers from the node's default: `NodeDefault::Level` against the player's operator level, `Nobody`
   for no one. The usage's operator level is not asked of a player.
2. A handler error denies the path and is logged. It never falls back to the operator level.
3. A source with no player behind it (the console, RCON, a command block, a command-block minecart, a function
   no player runs) has no UUID to ask about: it runs the path when its permission level meets the usage's
   level, as it did before nodes, whatever the handler would answer. A handler cannot deny an operator who
   reaches the path that way; give the usage the level such sources must have. A function or an advancement
   reward a player runs asks that player's node. A path two usages name takes the lower of their levels.
4. When the permission service could not be set up (two mods declared one node or one handler id), or
   `permission-handler` names a handler no mod provides (a typo, or the handler mod missing or disabled), the
   usage is left out of the command tree and logged. It never runs at an operator level. A mod's own
   `permission_query` calls are not changed by this.

A path whose check fails is left out of the command tree sent to that player (its nodes are not in the packet at
all) and of the completions the server answers them, and typing it answers as an unknown command. An argument the
server cannot parse on such a path still answers with that parse error, because the line is parsed before its node
is asked. Commands without a node keep their operator level, and vanilla's commands are unchanged.

What a player's tree leaves out is decided from answers the game keeps per player and node: each node is asked
once for a player, however many paths it gates, and the answer is kept until that player's tree is resent
(`player_resend_command_tree`, a join, a respawn, a dimension change) or an operator level changes. Players of
one level whose trees leave out the same paths are sent one tree, built once per sending pass. A run of a gated
path always asks the handler again, so a kept answer never lets a player run what the handler now refuses.

## Refreshing a player's command tree

`host.player_resend_command_tree(player)` sends one player their command tree again, as vanilla does on join,
respawn, dimension change and an operator change, with the mods' say on it. Call it when a handler's answers for
that player change: the answers the game kept for that player are dropped first and asked again, for their tree
and for the node-hidden players they see. Only that player's client is sent a packet. Called from inside `player_commands_sent` it does
nothing, as the pass that asked that hook sends the trees when it returns. The server checks every command run anyway, so a
stale tree affects only the suggestions the client shows.

It returns `Result<(), PlayerWorldRefusal>`, refusing with `Client` on a client, `Stale` for a player that is not
in the server's list (or a handle of an earlier open of the world) and `NoConnection` for a fake player. A
refusal sends nothing.

A handler that reads `host.player_permission_level` while a clickable sign or a function runs a command sees the
level that run has (2 for a sign, as in vanilla, where only an operator can write one), not the player's own. A
handler that needs the player's own level must not rely on it during sign or function commands.

## Hiding a player by a node

`host.player_hide_node(player, Some(&node))` is `player_hide` by a Boolean node: the player is hidden from every
player the node does not grant, in the Tab list, the world and their joining and leaving, and seen by those it
grants. `None` shows them again. The answers are the kept ones above, so call `player_resend_command_tree` for a
viewer whose answer changed; an operator change asks everyone again. A failed answer hides. A `player_hide`
level replaces a node hide and the other way round; `player_hidden` reads a node hide as level 255. It returns
false for a node that is not Boolean, a stale handle and on a client.

## What a node does not do

- A node does not change `/op`, the operator list, or any vanilla command or command-block check.
- `permission_query` keeps nothing: each query asks the handler again. Only a player's command tree and what
  they see of node-hidden players use kept answers.
- A handler cannot be chained with another handler; one answers each node.
