#!/usr/bin/env python3
"""Run a Wayland client behind a bind-version clamp.

Usage: wayland_bind_clamp.py -- COMMAND [ARGS...]

Some compositors bind a Wayland interface at a higher version than the
host server advertises. That bind is a protocol error. This proxy sits
between the client and the server, records the version of every advertised
global, and lowers any wl_registry.bind above it to the advertised
version. Message sizes do not change, and file descriptors travel with the
bytes they arrived with. It runs COMMAND with WAYLAND_DISPLAY pointing at
the proxy and exits with COMMAND's status.
"""

import array
import os
import selectors
import signal
import socket
import struct
import subprocess
import sys

MAX_FDS = 28
CHUNK = 65536


class Direction:
    """One byte stream between the client and the server, parsed message by message."""

    def __init__(self, source, sink, state, from_client):
        self.source = source
        self.sink = sink
        self.state = state
        self.from_client = from_client
        self.pending = bytearray()
        self.fds = []

    def pump(self):
        fds = array.array("i")
        data, ancdata, _flags, _addr = self.source.recvmsg(
            CHUNK, socket.CMSG_LEN(MAX_FDS * fds.itemsize)
        )
        if not data:
            return False
        for level, kind, payload in ancdata:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                fds.frombytes(payload[: len(payload) - (len(payload) % fds.itemsize)])
        self.fds.extend(fds)
        self.pending += data
        complete = self.complete_messages()
        if complete:
            out = bytes(self.pending[:complete])
            del self.pending[:complete]
            self.send(out)
        return True

    def complete_messages(self):
        offset = 0
        while len(self.pending) - offset >= 8:
            obj, size_opcode = struct.unpack_from("=II", self.pending, offset)
            size, opcode = size_opcode >> 16, size_opcode & 0xFFFF
            if size < 8 or len(self.pending) - offset < size:
                break
            self.inspect(obj, opcode, offset)
            offset += size
        return offset

    def inspect(self, obj, opcode, offset):
        body = offset + 8
        if self.from_client:
            if obj == 1 and opcode == 1:  # wl_display.get_registry(new_id)
                self.state["registries"].add(
                    struct.unpack_from("=I", self.pending, body)[0]
                )
            elif obj in self.state["registries"] and opcode == 0:  # wl_registry.bind
                name, length = struct.unpack_from("=II", self.pending, body)
                at = body + 8 + (length + 3) // 4 * 4
                version = struct.unpack_from("=I", self.pending, at)[0]
                advertised = self.state["globals"].get(name)
                if advertised is not None and version > advertised:
                    struct.pack_into("=I", self.pending, at, advertised)
        elif obj in self.state["registries"] and opcode == 0:  # wl_registry.global
            name, length = struct.unpack_from("=II", self.pending, body)
            at = body + 8 + (length + 3) // 4 * 4
            self.state["globals"][name] = struct.unpack_from("=I", self.pending, at)[0]

    def send(self, out):
        ancdata = []
        if self.fds:
            ancdata = [
                (
                    socket.SOL_SOCKET,
                    socket.SCM_RIGHTS,
                    array.array("i", self.fds).tobytes(),
                )
            ]
        sent = self.sink.sendmsg([out], ancdata)
        for fd in self.fds:
            os.close(fd)
        self.fds = []
        if sent < len(out):
            self.sink.sendall(out[sent:])


def serve(listener, upstream_path):
    selector = selectors.DefaultSelector()
    selector.register(listener, selectors.EVENT_READ)
    while True:
        for key, _events in selector.select():
            if key.fileobj is listener:
                client, _ = listener.accept()
                server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                server.connect(upstream_path)
                state = {"registries": set(), "globals": {}}
                selector.register(
                    client, selectors.EVENT_READ, Direction(client, server, state, True)
                )
                selector.register(
                    server, selectors.EVENT_READ, Direction(server, client, state, False)
                )
                continue
            direction = key.data
            try:
                alive = direction.pump()
            except OSError:
                alive = False
            if not alive:
                for sock in (direction.source, direction.sink):
                    try:
                        selector.unregister(sock)
                    except (KeyError, ValueError):
                        pass
                    sock.close()


def main():
    args = sys.argv[1:]
    if args[:1] == ["--"]:
        args = args[1:]
    if not args:
        sys.exit(__doc__)
    runtime = os.environ["XDG_RUNTIME_DIR"]
    display = os.environ["WAYLAND_DISPLAY"]
    upstream = display if display.startswith("/") else os.path.join(runtime, display)
    name = f"clamp-{os.getpid()}"
    listen_path = os.path.join(runtime, name)
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(listen_path)
    listener.listen(4)

    proxy = os.fork()
    if proxy == 0:
        try:
            serve(listener, upstream)
        finally:
            os._exit(0)
    listener.close()
    child = subprocess.Popen(args, env={**os.environ, "WAYLAND_DISPLAY": name})
    status = child.wait()
    os.kill(proxy, signal.SIGTERM)
    os.waitpid(proxy, 0)
    os.unlink(listen_path)
    sys.exit(status if status >= 0 else 128 - status)


if __name__ == "__main__":
    main()
