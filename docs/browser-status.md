# Try the server list in a browser

This developer example is a first step towards [#4153](https://github.com/horizon-rust/horizon/issues/4153).
Choose a local Java Edition server by name to check its advertised protocol, time a status
ping and see the online player count. The page uses HTTPS and the selection goes over
a secure WebSocket (WSS).
It runs separately from the dedicated server and its web panel.

## Run locally

Start two test servers you control on the same machine, for example on ports 25565 and 25566.
Enable server-list status replies. From the repository root, create a temporary certificate
for the loopback address and start the gateway.

```sh
lab=$(mktemp -d)
openssl req -x509 -newkey rsa:2048 -nodes -days 1 \
    -subj '/CN=Horizon local status' -addext 'subjectAltName=IP:127.0.0.1' \
    -keyout "$lab/key.pem" -out "$lab/cert.pem"
openssl x509 -in "$lab/cert.pem" -noout -fingerprint -sha256
cargo run --locked -p horizon-server --example browser_status -- \
    "$lab/cert.pem" "$lab/key.pem" lobby=25565 survival=25566
```

Open the printed HTTPS URL in a disposable browser profile. If using the self-signed
certificate, compare the fingerprint with the one above before accepting a local exception.
Keep the key private and leave the system trust store alone. Choose **survival**, press
**Check status**, then try **lobby**. Only pressing the button contacts a game server.
When done, stop the example with Ctrl+C and discard the temporary files and profile.

The page compares the advertised protocol number with Horizon’s current Java Edition
protocol. It reports a mismatch or an unknown protocol separately. An exact match says
nothing about account ownership, access lists, mods or whether a login would succeed.
This example does not try the desktop client’s optional older-server adapters.

The time in microseconds measures the gateway’s Minecraft Ping/Pong round trip on the
same connection, excluding the handshake and browser traffic. If a server omits player
counts or fails to echo the Ping, the other available results still appear.

For a check without game files, `cargo test --locked -p horizon-server --test browser_status`
runs the gateway against loopback status fixtures, including a different protocol and a
missing Pong. The test client trusts only its in-memory test certificate.

## Where the boundary is

The gateway listens on an OS-assigned port on `127.0.0.1`. Its command line accepts 1–32
unique names of up to 32 ASCII letters, digits, hyphens or underscores, each mapped to a
local port. Only configure your test servers. The example serves one request at a time
and has no accounts. Keep it on your own machine.

The gateway accepts one text command per connection to `/status` after checking the page
origin and host. Both server commands look up a configured name and use a maximum of
two seconds within the browser connection’s six-second deadline.

- `list` returns the configured names.
- `probe lobby` uses the launcher’s status exchange and the client’s Ping/Pong
  packet formats. The reply includes the advertised `protocol`, Horizon’s `expected` protocol and a `matches` flag.
  Both `protocol` and `matches` are `null` when the protocol is unknown. A matching Pong
  adds `pingUs` in microseconds. Available player counts add `online` and `max`.
- `status lobby` remains available for clients that only need `online` and `max`.

The page never supplies an address or packet payload. The native gateway constructs
the Minecraft packets and leaves server descriptions, icons and player names out of its
reply. The browser runs a small DOM and WebSocket test page. The example has no game
login, asset download, rendering, gameplay or integrated server. A playable client
still needs Microsoft sign-in and ownership checks.
