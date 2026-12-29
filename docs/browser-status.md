# Try the server list in a browser

This developer example is a first step towards [#4153](https://github.com/horizon-rust/horizon/issues/4153).
A browser can select a local Java Edition server by name and ask how many players are online.
The example uses HTTPS for the page and secure WebSockets (WSS) for the selection.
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
**Check status**, then try **lobby**. Merely loading the list does not contact either server.
When done, stop the example with Ctrl+C and discard the temporary files and profile.

For a check without game files, `cargo test --locked -p horizon-server --test browser_status`
runs the gateway against two loopback status fixtures. The test client trusts only its
in-memory test certificate.

## Where the boundary is

The gateway listens on an OS-assigned port on `127.0.0.1`. Its command line accepts 1–32
unique names of up to 32 ASCII letters, digits, hyphens or underscores, each mapped to a
local port. Only configure your test servers. The example serves one request at a time
and has no accounts. Keep it on your own machine.

The browser sends one text message per connection to `/status`. The gateway checks the page
origin and host. It answers `list` with the configured names. For `status lobby` it looks up
the name, then uses Horizon's existing `server_status::players` to send the Java Edition
status handshake and query. The reply contains only `online` and `max`, or an error.
The browser cannot supply a destination address or tunnel packets.

The browser side is a small DOM and WebSocket test page. The native gateway owns the
protocol and TCP I/O. There is no game login, asset download, rendering, gameplay or
integrated server. A playable client still needs Microsoft sign-in and ownership checks.
