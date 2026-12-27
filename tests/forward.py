# SPDX-License-Identifier: MPL-2.0
"""Disposable IPv6-to-IPv4 TCP forwarder for local TLS tests. No external connections."""
from contextlib import contextmanager
import select
import socket
import socketserver
import threading


class Forward(socketserver.ThreadingTCPServer):
    address_family = socket.AF_INET6
    daemon_threads = True
    request_queue_size = 128

    def __init__(self):
        super().__init__(("::1", 0), Relay)
        self.endpoint = f"[::1]:{self.server_address[1]}"
        self.target = None
        self.connections = 0
        self.active = set()
        self.lock = threading.Lock()

    def interrupt(self, count):
        with self.lock:
            streams = list(self.active)
        assert len(streams) == count, len(streams)
        for stream in streams:
            stream.shutdown(socket.SHUT_RDWR)

    def attach(self, ready):
        assert ready["forwarded"] and ready["url"] == f"wss://{self.endpoint}/play"
        ip, port = ready["listenAddress"].split(":")
        assert ip == "127.0.0.1" and 0 < int(port) <= 65535
        with self.lock:
            assert self.target in (None, (ip, int(port)))
            self.target = ip, int(port)


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        with self.server.lock:
            target = self.server.target
            self.server.connections += 1
            self.server.active.add(self.request)
        assert target is not None and target[0] == "127.0.0.1"
        downstream = self.request
        try:
            with socket.create_connection(target, timeout=3) as upstream:
                for stream in (downstream, upstream):
                    stream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    stream.settimeout(5)
                while True:
                    ready, _, _ = select.select([downstream, upstream], [], [], 10)
                    if not ready:
                        break
                    for source in ready:
                        data = source.recv(65536)
                        if not data:
                            return
                        (upstream if source is downstream else downstream).sendall(data)
        except (ConnectionError, TimeoutError):
            # An abrupt host or browser exit is part of the test.
            pass
        finally:
            with self.server.lock:
                self.server.active.remove(self.request)


@contextmanager
def forward(enabled):
    if not enabled:
        yield None
        return
    with Forward() as proxy:
        thread = threading.Thread(target=proxy.serve_forever, args=(.1,), daemon=True)
        thread.start()
        try:
            yield proxy
        finally:
            proxy.shutdown()
            thread.join()
