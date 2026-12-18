import socket
import sys
import threading
import time
import unittest
from unittest.mock import patch

with patch.object(sys, 'path', sys.path.copy()), patch.dict(sys.modules):
    from tools import far_link


def server_sending(payload):
    """A server that sends `payload` to whoever connects; returns its port."""
    sock = socket.socket()
    sock.bind(('127.0.0.1', 0))
    sock.listen(1)

    def serve():
        conn, _ = sock.accept()
        conn.sendall(payload)
        conn.close()

    threading.Thread(target=serve, daemon=True).start()
    return sock, sock.getsockname()[1]


def read_all(port):
    """What a client reads from the port, and when its first and last byte came."""
    # The backend can send while create_connection is still returning.
    start = time.perf_counter()
    client = socket.create_connection(('127.0.0.1', port))
    first = None
    got = 0
    while data := client.recv(65536):
        first = first or time.perf_counter() - start
        got += len(data)
    client.close()
    return got, first, time.perf_counter() - start


class FarLinkTests(unittest.TestCase):
    def listen_port(self):
        with socket.socket() as s:
            s.bind(('127.0.0.1', 0))
            return s.getsockname()[1]

    def test_the_link_delays_and_slows_what_the_server_sends_and_keeps_every_byte(self):
        payload = bytes(range(256)) * 400  # 102,400 bytes
        sock, server = server_sending(payload)
        listen = self.listen_port()
        # 200,000 bytes a second: the payload takes half a second; 100 ms before the first byte.
        proxy = far_link.serve(listen, server, 200_000, 0.1)
        try:
            got, first, last = read_all(listen)
        finally:
            proxy.close()
            sock.close()
        self.assertEqual(got, len(payload))
        self.assertGreaterEqual(first, 0.1)
        self.assertGreaterEqual(last, 0.1 + 0.4)
        self.assertLess(last, 2.0)

    def test_a_client_before_the_backend_starts_does_not_stop_the_proxy(self):
        listen = self.listen_port()
        backend_port = self.listen_port()
        proxy = far_link.serve(listen, backend_port, 0, 0)
        backend = socket.socket()
        try:
            # Nothing listens upstream yet: this client is dropped, promptly.
            client = socket.create_connection(('127.0.0.1', listen))
            self.assertEqual(client.recv(1), b'')
            client.close()
            # The backend starts afterwards and the next client gets through.
            backend.bind(('127.0.0.1', backend_port))
            backend.listen(1)

            def serve_once():
                conn, _ = backend.accept()
                conn.sendall(b'hello')
                conn.close()

            threading.Thread(target=serve_once, daemon=True).start()
            got, _, _ = read_all(listen)
            self.assertEqual(got, 5)
        finally:
            proxy.close()
            backend.close()

    def test_without_a_rate_only_the_delay_applies(self):
        sock, server = server_sending(b'x' * 100_000)
        listen = self.listen_port()
        proxy = far_link.serve(listen, server, 0, 0.05)
        try:
            got, first, last = read_all(listen)
        finally:
            proxy.close()
            sock.close()
        self.assertEqual(got, 100_000)
        self.assertGreaterEqual(first, 0.05)
        self.assertLess(last, 0.5)

    def test_a_second_byte_waits_for_its_own_delay(self):
        sender, src = socket.socketpair()
        dst, receiver = socket.socketpair()
        with sender, src, dst, receiver:
            receiver.settimeout(2)
            pipe = far_link.Pipe(src, dst, rate=0, delay=0.05)
            pipe.start()
            try:
                sender.sendall(b'a')
                # Two writes less than one Windows tick apart can share a coarse timestamp.
                time.sleep(0.008)
                sent = time.perf_counter()
                sender.sendall(b'b')
                self.assertEqual(receiver.recv(1), b'a')
                self.assertEqual(receiver.recv(1), b'b')
                self.assertGreaterEqual(time.perf_counter() - sent, 0.05)
            finally:
                sender.shutdown(socket.SHUT_WR)
                pipe.join(timeout=2)
            self.assertFalse(pipe.is_alive())


if __name__ == '__main__':
    unittest.main()
