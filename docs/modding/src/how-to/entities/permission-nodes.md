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
default handler: a handler was configured and none could be selected, so no handler answers and every permission
query is refused, as the nodes' commands are. A handler id is 1 to 128 bytes, and `default` is reserved.

A handler can answer independently of operator levels. Its failures are never a grant: an error, a trap or a
recursive query is an explicit `PermissionError`, and the protected action must treat it as a refusal. A handler
is synchronous: the server thread waits for its answer, so answer from what the mod already holds in memory, never
from disk or the network, and load or refresh that data outside the query. Integer,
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

## What a node does not do

- A node does not change `/op`, the operator list, or any vanilla command or command-block check.
- `permission_query` keeps nothing: each query asks the handler again.
- A handler cannot be chained with another handler; one answers each node.
