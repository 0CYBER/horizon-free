# Deciding about a server's resource packs

A client mod can take less of a server's resource pack than the player would, never more: it can't
accept a pack or answer the prompt. `client_packet` does not hear pack pushes and pops; these two
hooks do.

```rust,ignore
use mod_api::*;

struct PackRules;

#[mod_api::horizon_mod]
impl Hooks for PackRules {
    fn server_resource_pack_push(
        &self,
        _host: &mut dyn ClientHost,
        _event: &mut ServerResourcePackPushEvent<'_>,
    ) -> Option<ServerPackChoice> {
        // Textures yes, the server's shaders no.
        Some(ServerPackChoice::WithoutShaders)
    }

    fn server_resource_pack_pop(
        &self,
        _host: &mut dyn ClientHost,
        _event: &mut ServerResourcePackPopEvent<'_>,
    ) -> Flow {
        // Keep what is loaded while a proxy moves the player between its servers.
        Flow::Cancel
    }
}
```

## What the server is told

The statuses are `ServerboundResourcePackPacket.Action`'s.

| A push | Status sent |
|---|---|
| Left to the game (`None`) | As without a mod: `accepted`, `downloaded`, `successfully_loaded` for a pack taken; `declined` for one refused; `failed_download`, `failed_reload`, `discarded` or `invalid_url` when it goes wrong |
| `WithoutShaders` | The same as `None`, so `successfully_loaded` once it is loaded without its shaders |
| `Skip` of an optional pack | `declined`, and nothing else |
| `Skip` of a required pack, of a pack already taken, or of one whose id waits in the prompt | Ignored: the game handles the push as for `None` |

| A pop | Status sent |
|---|---|
| Left to the game, or cancelled | None: vanilla sends nothing for a pop |

`declined` is what the server list's "Server Resource Packs: Disabled" answers, and like it, `Skip`
does not silence a required pack: the player is asked. `Skip` changes no setting. A server may
disconnect a player who declines.

A cancelled pop leaves the server believing the pack is gone. Leaving the server drops every pack.
