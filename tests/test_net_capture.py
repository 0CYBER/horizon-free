"""Protocol framing and state transitions of the offline capture proxy."""
import io
import json
import socket
import tempfile
import threading
import time
import unittest
from pathlib import Path

from tools import net_capture


class VarIntTests(unittest.TestCase):
    def test_a_five_byte_varint_decodes_and_a_sixth_byte_is_refused(self):
        self.assertEqual(net_capture.read_varint(b"\xff\xff\xff\xff\x0f", 0), (-1, 5))
        with self.assertRaisesRegex(ValueError, "varint too long"):
            net_capture.read_varint(b"\x80\x80\x80\x80\x80\x01", 0)


class StateTests(unittest.TestCase):
    def test_play_start_configuration_keeps_acknowledgment_in_play(self):
        out = io.StringIO()
        names = {
            ("play", "clientbound"): ["start_configuration"],
            ("play", "serverbound"): ["configuration_acknowledged"],
            ("configuration", "clientbound"): ["registry_data"],
            ("configuration", "serverbound"): ["finish_configuration"],
        }
        session = net_capture.Session(1, out, names, threading.Lock(), full=False)
        session.state["clientbound"] = session.state["serverbound"] = "play"
        session.record("clientbound", 0, b"")
        self.assertEqual(session.state, {"clientbound": "configuration", "serverbound": "play"})
        session.record("clientbound", 0, b"")
        session.record("serverbound", 0, b"")
        self.assertEqual(session.state, {"clientbound": "configuration", "serverbound": "configuration"})
        session.record("serverbound", 0, b"")
        entries = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual([(e["state"], e["name"]) for e in entries], [
            ("play", "start_configuration"),
            ("configuration", "registry_data"),
            ("play", "configuration_acknowledged"),
            ("configuration", "finish_configuration"),
        ])


def _free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _frame(packet_id):
    """One framed packet with an empty payload; ids below 128 are one byte."""
    assert packet_id < 128
    return bytes([1, packet_id])


def _recv_exactly(sock, count):
    data = b""
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            break
        data += chunk
    return data


class ShutdownTests(unittest.TestCase):
    def test_stop_mid_connection_wakes_blocked_pipes_and_finishes_capture(self):
        frame = _frame(99)
        upstream_received = []
        accepted = []
        upstream_connected = threading.Event()

        server = socket.socket()
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind(("127.0.0.1", 0))
        server.listen()
        upstream_port = server.getsockname()[1]

        def fake_upstream():
            conn, _ = server.accept()
            accepted.append(conn)
            conn.settimeout(10)
            upstream_connected.set()
            try:
                while True:
                    data = conn.recv(4096)
                    if not data:
                        break
                    upstream_received.append(data)
            except OSError:
                pass

        upstream_thread = threading.Thread(target=fake_upstream, daemon=True)
        upstream_thread.start()

        client = None
        serve_thread = None
        stop = threading.Event()
        listen_port = _free_port()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                capture = Path(tmp) / "capture.jsonl"
                ready = threading.Event()
                serve_thread = threading.Thread(
                    target=net_capture.serve,
                    args=(listen_port, f"127.0.0.1:{upstream_port}", capture,
                          False, ready, stop),
                    daemon=True)
                serve_thread.start()
                self.assertTrue(ready.wait(5), "proxy never started listening")

                client = socket.create_connection(("127.0.0.1", listen_port), timeout=5)
                client.settimeout(5)
                self.assertTrue(upstream_connected.wait(5),
                                "proxy never connected to the upstream server")

                # One framed packet each way; afterwards both pipe threads
                # are blocked in recv on an otherwise idle connection.
                accepted[0].sendall(frame)
                self.assertEqual(_recv_exactly(client, len(frame)), frame)
                client.sendall(frame)
                deadline = time.monotonic() + 5
                while b"".join(upstream_received) != frame and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertEqual(b"".join(upstream_received), frame)

                started = time.monotonic()
                stop.set()
                serve_thread.join(timeout=10)
                elapsed = time.monotonic() - started
                self.assertFalse(serve_thread.is_alive(), "serve did not exit after stop")
                # Prompt means the blocked recvs were woken by shutting the
                # sockets down, not left to the join timeout in Session.close.
                self.assertLess(elapsed, 5)

                entries = net_capture.load(capture)
                packets = [e for e in entries if "name" in e]
                self.assertEqual(sorted((e["dir"], e["id"]) for e in packets),
                                 [("c2s", 99), ("s2c", 99)])
                self.assertEqual([e for e in entries if e.get("event") == "error"], [])

                # The proxy shut the client-facing socket down...
                self.assertEqual(client.recv(1), b"")
                # ...and no pipe wrote to the capture after serve returned.
                before = capture.read_bytes()
                time.sleep(0.2)
                self.assertEqual(capture.read_bytes(), before)
        finally:
            stop.set()
            if serve_thread is not None:
                serve_thread.join(timeout=10)
            if client is not None:
                client.close()
            for conn in accepted:
                conn.close()
            server.close()
            upstream_thread.join(timeout=5)
