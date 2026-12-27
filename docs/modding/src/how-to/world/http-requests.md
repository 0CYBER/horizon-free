# HTTP requests

`host.http_get(url, token)` fetches a URL without making the tick wait: it returns a ticket at once, and
`Hooks::http_response` on a server or `Hooks::client_http_response` on a client brings the answer on a later tick. A mod
that checks a ban list, posts a status or reads a web API uses it. Nothing is allowed by default: the mod declares
`[native] http = true`, and on a server the admin must also allow the host.

## Allowing it

The mod asks in its own manifest. This is the same kind of flag as `world_control`, `level_reset` and `level_unload`: the
`capabilities` list is what a content mod adds to the world and stays `["registries"]`. The game reads the flag from
the native package it loaded for the mod, so it is native-only: a wasm mod that implements `http_response` is refused
at load.

```toml
[native]
http = true
```

On a **client**, the declaration alone allows any public `http`/`https` host: a request to a local address, or to a
name that resolves to a local address, fails without connecting. Redirects are not followed, the body limit is 1 MiB
unless the mod asks for another with `http_get_with_limit` (at most 8 MiB), the deadline is 10 seconds, and answers arrive at the start of a later client tick through `client_http_response` with the
same `HttpTicket`, token and `HttpOutcome` fields. A client mod cannot reach a local service.

On a **server**, list the requested hosts in `server.toml`, one table per mod id. A mod with no table or two empty
lists reaches nothing. When starting through `horizon-server`, the owner runs `horizon-server permissions review`
and `horizon-server permissions allow REQUEST` for each destination they trust. The owner can also delegate a
request to an administrator in the local panel. Restart the engine to apply decisions. Review again after an
engine or mod code change. These controls apply to the HTTP API and do not restrict a native library's own sockets.

```toml
[mod_http.my_mod]
hosts = ["api.example.com", "status.example.com:8443"]
local_hosts = ["nas.lan:8080"]   # optional: names that may resolve to a local address
max_body_kib = 512        # optional, 1 to 8192, default 1024
timeout_seconds = 10      # optional, 1 to 30, default 10
```

A host is a name or an IP address, exact and without case (no wildcards, schemes or paths); an IPv6 address is
`[::1]:8080`. `host` alone means the scheme's default port (80 for `http`, 443 for `https`); `host:port` means that
port only. Another host, a sub-domain or another port is refused. The section is checked when the server starts, and
a wrong one logs an error and allows nothing.

**Local addresses.** A name is resolved once per request, and the request connects only to the addresses that
resolution returned, under the name it asked for. A name in `hosts` must resolve to public addresses only: if any
address is loopback, private, link-local (cloud metadata included), shared (100.64/10) or otherwise not public, the
request fails as `Connection`, nothing is sent, and the server log says why, naming the mod, host and port only. Public
means IPv4 outside the special-purpose ranges, and IPv6 in global unicast space (2000::/3) outside the special-purpose
blocks that are not globally reachable (documentation, benchmarking, ORCHID, Teredo and the like). To let a mod reach a
local service, list its literal address in `hosts` (`127.0.0.1:8080`, `[::1]:8080`), or its name in `local_hosts`.

`local_hosts` is a separate request, written like `hosts`. An approved name there is reached at the port its entry names, at
whatever addresses its DNS returns, local or public. Listing a name there trusts that name's DNS to choose where the
request goes.

## Asking and answering

```rust,ignore
const STATUS: u64 = 1;

#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn player_logged_in(&self, host: &mut dyn ServerHost, _: &mut PlayerLoggedInEvent<'_>) {
        match host.http_get("https://api.example.com/status", STATUS) {
            Ok(ticket) => { /* keep it if the mod has several requests in flight */ }
            Err(HttpRefusal::HostNotAllowed) => { /* the admin's list does not name it */ }
            Err(_) => {}
        }
    }

    fn http_response(&self, _host: &mut dyn ServerHost, event: &mut HttpResponseEvent<'_>) {
        if event.token != STATUS {
            return;
        }
        match event.outcome {
            HttpOutcome::Response { status: 200, body } => { /* the whole body */ }
            HttpOutcome::Response { status, .. } => { /* any other status is a response too */ }
            HttpOutcome::Failed(why) => { /* Timeout, TooLarge or Connection */ }
        }
    }
}
```

| Call | Meaning |
| --- | --- |
| `host.http_get(url, token) -> Result<HttpTicket, HttpRefusal>` | Starts a GET and returns at once. |
| `host.http_get_with_limit(url, token, max_body_kib) -> Result<HttpTicket, HttpRefusal>` | Client only: `http_get` with a body limit in KiB, brought into 1 to 8192 (`http_get` uses 1024). |
| `Hooks::http_response(host, event)` | Server-side answer; `event.owner`, `event.ticket`, `event.token`, `event.outcome`; only the asking mod hears it. |
| `Hooks::client_http_response(host, event)` | Client-side answer with the same fields at the start of a later client tick. |

**Refusals.** `NotInMod` outside a mod's hook; `NotPermitted` without `[native] http` in the native package loaded
for the calling mod (another mod's declaration, or another file with the same id, does not count) and on a client;
`InvalidUrl` for anything but an absolute `http` or `https` URL, or one with a user name or password; `HostNotAllowed`
for a host and port the admin did not list; `TooMany` with `MAX_PENDING_HTTP` (8) requests of the mod still waiting, or
with the server's 32 requests in flight across all mods. A request keeps its place, and counts toward the mod's 8,
until its threads end, so one mod cannot hold more than 8 of the 32. A refused call sends nothing. A client mod's
request needs `[native] http = true` and reaches public addresses only.

**Timing.** The request runs on a thread of its own. Finished requests are answered at the start of a server tick, right
after `server_tick`'s start phase and after the due tasks, in the order they finished. An answer is never handed over in
the tick that asked: each tick hands over what had arrived by the end of the previous tick's answers, at most 16
answers (fewer once 8 MiB of bodies are handed over), and leaves the rest for the next tick. The answer is dropped, not
delayed, when the world closes. A request still running then keeps its place among the server's 32 until it ends.

**Limits.** On a server, the body limit and the time limit come from the admin's table, never above 8 MiB and 30
seconds. On a client, the time limit is always 10 seconds and the body limit is 1 MiB, or what the mod passes to
`http_get_with_limit`, never above 8 MiB; a public feed of a few megabytes needs it
(`host.http_get_with_limit(url, token, 6 * 1024)` accepts up to 6 MiB). The time
limit is one deadline for the whole request: resolving the name, connecting, the TLS handshake and reading the body.
By then the request is over, as a `Timeout` failure at worst; a transfer still running at the deadline keeps its place
among the server's 32 until it ends. The deadline is the request's, not the hook's: the answer is handed over at a later
tick (see **Timing**), so `http_response` can run after it, when a pause or the tick budget holds the answer for a
later tick. A longer body fails the request as `TooLarge` and none of it is given. Any status is a response: a 404 or a 500 comes back as
`Response`. Redirects are not followed (a 3xx comes back as it is, so a redirect cannot leave the list), only `GET` is
sent, and the mod cannot set headers.

**Not covered.** The list names hosts: an admin who lists a public name trusts whoever controls its DNS to point it at
a public service the admin meant, though never at a local one. A name resolver that does not answer cannot be stopped:
the request fails at its deadline, and the resolver's thread keeps one of the server's 32 places until it returns.
