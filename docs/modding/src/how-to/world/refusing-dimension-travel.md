# Refusing dimension travel

`entity_travel_to_dimension` runs before a server entity moves to the target
level. Return `Flow::Cancel` to refuse that entity's travel. Passengers are
asked recursively: refusing one leaves it dismounted in the source level,
with its own passengers, without refusing the vehicle's transition. Discarding
an entity through its handle during the callback also prevents its travel.
Callbacks may change riding relationships. An original passenger edge is restored
only if the checked mount operation still permits it; otherwise the passenger
stays behind, without overwriting any new vehicle chosen by a callback.
A falling block ticks outside the level's entity list, so its handle is not
accessible during this callback.

## Check an End gateway before travel

An End gateway moves a player within one level. A border mod can check the
target during `player_teleport_end_gateway`, before the server loads the exit.
Use `host.player(event.player)` and `player.level(host)` to get the traveller's
level, then call `level.end_gateway_target(host, event.gateway)`.

- `EndGatewayTarget::Exact(pos)` gives the landing position.
- `EndGatewayTarget::NearExit(pos)` gives the saved exit. The server searches
  for a landing near that point.
- `EndGatewayTarget::SearchStart(pos)` gives the start of the island search
  for an End gateway without a saved exit. The destination can be far from it.

Only the entrance chunk needs to be loaded. The read starts no search and
keeps no chunks loaded. Outside the End, a gateway without a stored exit
returns `PortalError::NoExit`. If a border rule needs the actual landing, use
`level.portal_destination(host, event.gateway, size)` when the exit is loaded.
A mod can cancel uncertain trips instead of treating a search point as a safe
landing.
