#!/usr/bin/env python3
"""A slow, far away link between a Horizon client and a server, for far terrain benchmarks.

    far_link.py LISTEN_PORT SERVER_PORT [--rate BYTES_PER_SECOND] [--delay MILLISECONDS]

Listens on 127.0.0.1:LISTEN_PORT and forwards each connection to 127.0.0.1:SERVER_PORT. Every byte the server
sends takes `--delay` ms to arrive (and the client's, too) and leaves at most `--rate` bytes a second towards the
client (0: no limit). No root needed, unlike `tc netem`. `far_bench.py --link RATE,DELAY` starts it for the bots.
The proxy stops reading from the server while its own queue is full, so a slow link backs up into the server's
socket as a real one does.
"""
import argparse
import collections
import socket
import threading
import time


class Pipe(threading.Thread):
    """Bytes from `src` to `dst`, each held `delay` seconds and sent no faster than `rate` bytes a second."""

    def __init__(self, src, dst, rate, delay):
        super().__init__(daemon=True)
        self.src, self.dst, self.rate, self.delay = src, dst, rate, delay
        self.queue = collections.deque()
        self.queued = 0
        # What the link holds in flight: its delay at its rate, and a little.
        self.room = max(64 * 1024, int(rate * delay)) if rate else 8 << 20
        self.cond = threading.Condition()
        self.done = False

    def run(self):
        threading.Thread(target=self.read, daemon=True).start()
        # On Windows Python 3.12 monotonic() can have 15.625 ms ticks.
        # Use the high-resolution clock for both queued delays and rate pacing.
        sent_at = time.perf_counter()
        while True:
            with self.cond:
                while not self.queue and not self.done:
                    self.cond.wait()
                if not self.queue:
                    break
                ready, data = self.queue.popleft()
            wait = ready - time.perf_counter()
            if wait > 0:
                time.sleep(wait)
            try:
                for i in range(0, len(data), 1500):
                    chunk = data[i:i + 1500]
                    if self.rate:
                        sent_at = max(sent_at, time.perf_counter() - 0.01) + len(chunk) / self.rate
                        wait = sent_at - time.perf_counter()
                        if wait > 0:
                            time.sleep(wait)
                    self.dst.sendall(chunk)
            except OSError:
                with self.cond:
                    self.done = True
                    self.cond.notify_all()
                break
            with self.cond:
                self.queued -= len(data)
                self.cond.notify_all()
        for s in (self.src, self.dst):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def read(self):
        while True:
            try:
                data = self.src.recv(65536)
            except OSError:
                data = b''
            with self.cond:
                if not data:
                    self.done = True
                    self.cond.notify_all()
                    return
                while self.queued >= self.room and not self.done:
                    self.cond.wait()
                self.queue.append((time.perf_counter() + self.delay, data))
                self.queued += len(data)
                self.cond.notify_all()


class Proxy:
    """A listening socket and its accept thread, as `serve` started them."""

    def __init__(self, sock, thread):
        self.sock = sock
        self.thread = thread

    def close(self):
        # Closing alone does not reliably wake a thread blocked in accept();
        # shutdown first (its error when already closed is fine), then join.
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()
        self.thread.join()


def serve(listen, server, rate, delay):
    """Forwards until killed; returns the Proxy, its accept thread already started."""
    sock = socket.socket()
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(('127.0.0.1', listen))
    sock.listen(64)

    def accept():
        while True:
            try:
                client, _ = sock.accept()
            except OSError:
                return  # The listener was shut down by Proxy.close.
            try:
                upstream = socket.create_connection(('127.0.0.1', server))
            except OSError:
                # No backend yet (it may start later): drop this client and
                # keep accepting, instead of losing the only accept thread.
                client.close()
                continue
            for s in (client, upstream):
                s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            Pipe(client, upstream, 0, delay).start()
            Pipe(upstream, client, rate, delay).start()

    t = threading.Thread(target=accept, daemon=True)
    t.start()
    return Proxy(sock, t)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('listen', type=int)
    p.add_argument('server', type=int)
    p.add_argument('--rate', type=int, default=0, help='bytes a second towards the client; 0: no limit')
    p.add_argument('--delay', type=float, default=0, help='milliseconds each way')
    a = p.parse_args()
    serve(a.listen, a.server, a.rate, a.delay / 1000)
    threading.Event().wait()


if __name__ == '__main__':
    main()
