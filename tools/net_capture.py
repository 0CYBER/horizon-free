#!/usr/bin/env python3
"""A decoding TCP proxy for the Minecraft 26.3 protocol (offline mode, no
encryption): clients connect to LISTEN, it forwards to TARGET and records
every packet in both directions as JSON lines (time, direction, state, id,
name, size and the payload), following the connection state through the
handshake, login, configuration and play (and back to configuration).

  net_capture.py proxy --listen 25570 --target localhost:25565 --out capture.jsonl

For isolated synthetic offline sessions use proxy --sealed (127.0.0.1 only,
stop after the client exits) and `diff --sealed A B [--start T --end U]
[--mask player_position.teleport]`. This distinct format contains no login
or serverbound records. Never share captures. See wire_fixture.py.

The packet names come from crates/horizon-protocol/src/ids.rs, which is
generated from vanilla's packets report. `summary` prints what a capture
contains, `diff` compares the packet sequences of two captures (for example
Horizon hosting and a vanilla server serving the same world).
"""
import argparse
from contextlib import contextmanager
import json
import re
import select
import socket
import sys
import threading
import time
import zlib
from collections import Counter
from pathlib import Path

if __package__:
    from . import wire_fixture
else:
    import wire_fixture

ROOT = Path(__file__).resolve().parents[1]
STATES = ["handshake", "status", "login", "configuration", "play"]


def load_names(path=ROOT / "crates/horizon-protocol/src/ids.rs"):
    """{(state, direction): [name by id]} from the generated id tables."""
    text = path.read_text()
    names = {}
    for state in STATES:
        block = re.search(r"pub mod %s \{(.*?)\n\}" % state, text, re.S)
        if not block:
            continue
        for direction in ("clientbound", "serverbound"):
            part = re.search(r"pub mod %s \{.*?NAMES: &\[&str\] = &\[(.*?)\];" % direction,
                             block.group(1), re.S)
            if part:
                names[(state, direction)] = re.findall(r'"([^"]+)"', part.group(1))
    return names


def read_varint(data, pos):
    value = shift = 0
    while True:
        if shift > 28:  # VarInt is at most five 7-bit bytes; a fifth continuation byte is already invalid.
            raise ValueError("varint too long")
        if pos >= len(data):
            raise IndexError("truncated varint")
        b = data[pos]
        pos += 1
        value |= (b & 0x7F) << shift
        shift += 7
        if not b & 0x80:
            if value & 0x80000000:
                value -= 1 << 32
            return value, pos


class Session:
    """The state both directions of one connection share."""

    def __init__(self, conn_id, out, names, lock, full, fixture=None):
        self.fixture = fixture
        self.stream = wire_fixture.Stream(conn_id) if fixture else None
        self.id = conn_id
        self.state = {"clientbound": "handshake", "serverbound": "handshake"}
        self.threshold = -1
        self.out = out
        self.names = names
        self.lock = lock
        self.full = full
        self.start = time.time()
        self.stopping = threading.Event()
        self.closed = threading.Event()
        self.pipes = []
        self._close_lock = threading.Lock()

    def _sockets(self):
        socks = []
        for pipe in self.pipes:
            for sock in (pipe.src, pipe.dst):
                if sock not in socks:
                    socks.append(sock)
        return socks

    def stop_pipes(self):
        self.stopping.set()
        for sock in self._sockets():
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def close(self, timeout=5.0):
        """Wake pipes blocked in recv/send, join them, mark the session done.

        Idempotent. Signal the pipes and shut down both sockets before
        joining. A pipe that has not exited after `timeout` gets its sockets
        hard-closed and one last brief join. Safe to call from a pipe thread.
        """
        with self._close_lock:
            current = threading.current_thread()
            live = [p for p in self.pipes if p.is_alive() and p is not current]
            if not self.stopping.is_set():
                self.stop_pipes()
            deadline = time.monotonic() + timeout
            for pipe in live:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                pipe.join(remaining)
            live = [p for p in live if p.is_alive()]
            # Even a clean shutdown leaves the socket handles open.
            for sock in self._sockets():
                try:
                    sock.close()
                except OSError:
                    pass
            for pipe in live:
                pipe.join(1.0)
            self.closed.set()

    def name(self, direction, packet_id):
        table = self.names.get((self.state[direction], direction), [])
        return table[packet_id] if 0 <= packet_id < len(table) else f"unknown_{packet_id}"

    def record(self, direction, packet_id, payload):
        state = self.state[direction]
        name = self.name(direction, packet_id)
        if self.fixture:
            if state == 'play':
                with self.lock:
                    self.fixture.record(self.stream, direction, name, packet_id, payload)
            self.transition(direction, name, payload)
            return
        entry = {
            "conn": self.id,
            "t": round(time.time() - self.start, 4),
            "dir": "s2c" if direction == "clientbound" else "c2s",
            "state": state,
            "id": packet_id,
            "name": name,
            "size": len(payload),
        }
        if self.full or len(payload) <= 4096:
            entry["data"] = payload.hex()
        else:
            entry["head"] = payload[:512].hex()
        with self.lock:
            self.out.write(json.dumps(entry) + "\n")
            self.out.flush()
        self.transition(direction, name, payload)

    def transition(self, direction, name, payload):
        s = self.state
        if direction == "serverbound":
            if s["serverbound"] == "handshake" and name == "intention":
                pos = read_varint(payload, 0)[1]
                length, pos = read_varint(payload, pos)
                intent = read_varint(payload, pos + length + 2)[0]
                nxt = {1: "status", 2: "login", 3: "login"}.get(intent, "login")
                s["serverbound"] = s["clientbound"] = nxt
            elif s["serverbound"] == "login" and name == "login_acknowledged":
                s["serverbound"] = s["clientbound"] = "configuration"
                # 26.4 enables compression framing only when the login is
                # acknowledged (ServerLoginPacketListenerImpl.
                # applyConnectionOptions), not when setup_compression is
                # sent; the ack itself is still unframed.
                if getattr(self, "requested_threshold", None) is not None:
                    self.pending_threshold = self.requested_threshold
            elif s["serverbound"] == "configuration" and name == "finish_configuration":
                s["serverbound"] = s["clientbound"] = "play"
            elif s["serverbound"] == "play" and name == "configuration_acknowledged":
                s["serverbound"] = s["clientbound"] = "configuration"
        elif direction == "clientbound" and s["clientbound"] == "play" and name == "start_configuration":
            # The server starts sending configuration packets, but the client's
            # acknowledgment is still a play packet. Switch its direction only
            # after recording configuration_acknowledged above.
            s["clientbound"] = "configuration"
        elif s["clientbound"] == "login" and name in ("login_compression", "setup_compression"):
            self.requested_threshold = read_varint(payload, 0)[0]


class Pipe(threading.Thread):
    def __init__(self, session, direction, src, dst):
        super().__init__(daemon=True)
        self.session, self.direction, self.src, self.dst = session, direction, src, dst
        self.clean = False

    def run(self):
        buffer = b""
        s = self.session
        try:
            while True:
                if sys.platform == "win32":
                    # Winsock can leave a pending recv asleep after shutdown.
                    # Bound the read wait without timing out the other pipe's sendall.
                    readable, _, _ = select.select([self.src], [], [], 0.25)
                    if s.stopping.is_set():
                        return
                    if not readable:
                        continue
                chunk = self.src.recv(1 << 16)
                if not chunk:
                    self.clean = not buffer
                    break
                buffer += chunk
                frames = []
                while True:
                    try:
                        length, pos = read_varint(buffer, 0)
                    except IndexError:
                        break
                    if length <= 0:
                        raise ValueError('invalid frame length')
                    if len(buffer) < pos + length:
                        break
                    frames.append(buffer[:pos + length])
                    body, buffer = buffer[pos:pos + length], buffer[pos + length:]
                    threshold = s.threshold
                    if threshold >= 0:
                        size, p = read_varint(body, 0)
                        body = zlib.decompress(body[p:]) if size else body[p:]
                        if size and size != len(body):
                            raise ValueError('wrong decompressed size')
                    packet_id, p = read_varint(body, 0)
                    s.record(self.direction, packet_id, body[p:])
                    # The compression threshold applies after its packet, in
                    # both directions; the client answers only after reading it.
                    pending = getattr(s, "pending_threshold", None)
                    if pending is not None:
                        s.threshold = pending
                        s.pending_threshold = None
                    # State switches must be in effect before the peer can
                    # answer, so forward each frame after recording it.
                    self.dst.sendall(frames.pop())
        except (OSError, ValueError, IndexError, zlib.error) as e:
            if s.fixture:
                return
            try:
                with s.lock:
                    s.out.write(json.dumps({"conn": s.id, "event": "error", "dir": self.direction,
                                            "error": str(e)}) + "\n")
                    s.out.flush()
            except (OSError, ValueError):
                pass
        finally:
            if s.fixture and self.clean:
                # A clean half-close must not throw away the peer's last frames.
                try:
                    self.dst.shutdown(socket.SHUT_WR)
                except OSError:
                    pass
                if all(p.clean for p in s.pipes):
                    s.closed.set()
            else:
                s.stop_pipes()
                s.closed.set()


def serve(listen, target, out_path, full=False, ready=None, stop=None, sealed=False, observe=None):
    names = load_names()
    host, port = target.rsplit(":", 1)
    if sealed and host != '127.0.0.1':
        raise ValueError('sealed fixtures require a loopback target')
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", listen))
    server.listen()
    server.settimeout(0.5)
    lock = threading.Lock()
    conn_id = 0
    sessions = []
    try:
        with open(out_path, "x" if sealed else "a") as out:
            fixture = wire_fixture.Writer(out, observe) if sealed else None
            if ready:
                ready.set()
            try:
                while not (stop and stop.is_set()):
                    try:
                        client, _ = server.accept()
                    except socket.timeout:
                        continue
                    conn_id += 1
                    try:
                        upstream = socket.create_connection((host, int(port)))
                    except OSError as e:
                        client.close()
                        if fixture:
                            fixture.failed = True
                            continue
                        with lock:
                            out.write(json.dumps({"conn": conn_id, "event": "error",
                                                  "error": f"upstream: {e}"}) + "\n")
                        continue
                    for sock in (client, upstream):
                        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    session = Session(conn_id, out, names, lock, full, fixture)
                    pipes = [Pipe(session, "serverbound", client, upstream),
                             Pipe(session, "clientbound", upstream, client)]
                    session.pipes.extend(pipes)
                    if not fixture:
                        active = []
                        for previous in sessions:
                            if any(p.is_alive() for p in previous.pipes):
                                active.append(previous)
                            else:
                                previous.close()
                        sessions = active
                    sessions.append(session)
                    for pipe in pipes:
                        pipe.start()
            except KeyboardInterrupt:
                if not fixture:
                    raise
            finally:
                # Inside the `with`: every pipe must finish (last writes
                # included) before `out` is closed by leaving the block.
                for session in sessions:
                    if fixture and not session.closed.wait(2):
                        fixture.failed = True
                    session.close()
            if fixture and not fixture.failed and sessions and all(
                    all(p.clean and not p.is_alive() for p in s.pipes) for s in sessions):
                recorded = [s for s in sessions if s.stream.count]
                if recorded:
                    for session in recorded:
                        fixture.write(session.stream.seal())
                    fixture.write({'connections': len(recorded)})
    finally:
        server.close()


@contextmanager
def sealed_proxy(listen, port, path, observe=None):
    """Stop only after the scripted clients have exited; wait for the seal."""
    ready, stop = threading.Event(), threading.Event()
    thread = threading.Thread(target=serve, args=(listen, f'127.0.0.1:{port}', path),
                              kwargs=dict(ready=ready, stop=stop, sealed=True, observe=observe))
    thread.start()
    try:
        if not ready.wait(5):
            raise RuntimeError('fixture proxy failed to start')
        yield
    finally:
        stop.set()
        thread.join()


def load_sealed(path):
    return wire_fixture.load(path, load_names()['play', 'clientbound'])


def start_background(listen, target, out_path, full=False):
    """Run the proxy on a thread; returns the stop event. Setting it shuts
    every session down on that thread (sockets shut, pipes joined) before
    the capture file is closed."""
    ready, stop = threading.Event(), threading.Event()
    threading.Thread(target=serve, args=(listen, target, out_path, full, ready, stop),
                     daemon=True).start()
    ready.wait(5)
    return stop


def load(path):
    return [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()]


def play_sessions(entries):
    """Connections that reached the play state."""
    return sorted({e["conn"] for e in entries if e.get("state") == "play"})


def summary(entries, conn=None):
    lines = []
    conns = [conn] if conn else sorted({e["conn"] for e in entries})
    for c in conns:
        mine = [e for e in entries if e["conn"] == c and "name" in e]
        lines.append(f"connection {c}: {len(mine)} packets")
        counts = Counter((e["dir"], e["state"], e["name"]) for e in mine)
        for (d, s, n), k in sorted(counts.items()):
            size = sum(e["size"] for e in mine if (e["dir"], e["state"], e["name"]) == (d, s, n))
            lines.append(f"  {d} {s:13} {n:40} x{k:<6} {size} bytes")
        for e in entries:
            if e["conn"] == c and e.get("event") == "error":
                lines.append(f"  error ({e.get('dir')}): {e['error']}")
    return "\n".join(lines)


def sequence(entries, conn, direction="s2c", until="player_position"):
    """Packet names in order, up to and including the first `until`."""
    out = []
    for e in entries:
        if e["conn"] != conn or e.get("dir") != direction or "name" not in e:
            continue
        out.append(f"{e['state']}/{e['name']}")
        if e["name"] == until and e["state"] == "play":
            break
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("proxy")
    p.add_argument("--listen", type=int, required=True)
    p.add_argument("--target", required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--full", action="store_true", help="keep every payload in full")
    p.add_argument("--sealed", action="store_true", help="synthetic loopback fixture v1 (new file)")
    s = sub.add_parser("summary")
    s.add_argument("capture", type=Path)
    d = sub.add_parser("diff")
    d.add_argument("a", type=Path)
    d.add_argument("b", type=Path)
    d.add_argument("--until", help="legacy name diff only (default: player_position)")
    d.add_argument("--sealed", action="store_true", help="require sealed v1 captures; compare all play packets")
    d.add_argument("--start", type=int, help="first included client tick")
    d.add_argument("--end", type=int, help="first excluded client tick")
    d.add_argument("--mask", action="append", default=[], metavar="PACKET.FIELD")
    args = parser.parse_args()
    if args.command == "proxy":
        serve(args.listen, args.target, args.out, args.full, sealed=args.sealed)
    elif args.command == "summary":
        print(summary(load(args.capture)))
    elif args.sealed:
        if args.until:
            parser.error('--until cannot truncate a sealed diff')
        try:
            difference = wire_fixture.compare(load_sealed(args.a), load_sealed(args.b),
                                              args.start or 0, args.end, args.mask)
        except (OSError, ValueError) as error:
            parser.error(str(error))
        if difference:
            sys.exit(difference)
        print('identical clientbound play sequence')
    else:
        if args.mask or args.start is not None or args.end is not None:
            parser.error('tick windows and field masks require --sealed')
        args.until = args.until or 'player_position'
        import difflib
        a, b = load(args.a), load(args.b)
        sa = sequence(a, play_sessions(a)[0], until=args.until)
        sb = sequence(b, play_sessions(b)[0], until=args.until)
        sys.stdout.writelines(difflib.unified_diff([x + "\n" for x in sa], [x + "\n" for x in sb],
                                                   str(args.a), str(args.b)))


if __name__ == "__main__":
    main()
