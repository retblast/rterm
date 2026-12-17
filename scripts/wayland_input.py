"""Raw Wayland input for the native checks.

The fixture compositor has no mouse and no keyboard. The link check needs
a control click, so the pointer must carry the keyboard modifiers. The
drop check needs a data source that offers a file to the pane. This
module speaks the small part of the Wayland protocol that those checks
need. It has no dependency outside the standard library.

The client keeps one connection to the compositor. The compositor sends
the keymap with the keyboard events, so the virtual keyboard reuses that
keymap. The drag source answers the request of the compositor with the
file list when the target asks for the data.
"""

import mmap
import os
import socket
import struct
import time
from urllib.parse import quote

# The wl_pointer button codes.
BUTTON_LEFT = 0x110

# The event numbers of the protocol interfaces that this module reads.
REGISTRY_GLOBAL = 0
SEAT_CAPABILITIES = 0
POINTER_ENTER = 0
POINTER_BUTTON = 3
DATA_SOURCE_SEND = 1
DATA_SOURCE_CANCELLED = 2
LAYER_SURFACE_CONFIGURE = 0

# The seat capability of a pointer.
POINTER_CAPABILITY = 1

# The layer of the peer surface. The overlay layer sits over the window
# of the application.
LAYER_OVERLAY = 3
# The anchor of the peer surface. The top and the left corner place the
# surface at the top left of the output.
ANCHOR_TOP_LEFT = 1 | 4


class ProtocolError(RuntimeError):
    """The compositor did not send what the check needs."""


class Client:
    """A Wayland client that reads and writes the wire protocol."""

    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.settimeout(10)
        self.socket.connect(str(path))
        self.buffer = b""
        self.pending_fds = []
        self.next_id = 1
        self.interfaces = {}
        self.globals = {}
        self.events = []
        self.display = self.next_id
        self.registry = self._create()
        self.interfaces[self.registry] = "wl_registry"
        self.request(self.display, 1, self.registry)
        self.sync = self._create()
        self.request(self.display, 0, self.sync)

    def _create(self):
        self.next_id += 1
        return self.next_id

    def request(self, obj, opcode, *args):
        """Send one request.

        An argument is an integer, a bytes string or a file descriptor
        wrapped in a tuple. A file descriptor takes no space in the
        message. The compositor reads it from the descriptor list of the
        socket.
        """
        words = []
        fds = []
        for arg in args:
            if isinstance(arg, int):
                words.append(arg)
            elif isinstance(arg, bytes):
                # A string argument carries its length with the null byte.
                text = arg + b"\0"
                size = (len(text) + 3) // 4
                words.append(len(text))
                words.extend(struct.unpack(f"{size}I", text.ljust(size * 4, b"\0")))
            elif isinstance(arg, tuple):
                fds.append(arg[1])
            else:
                raise TypeError(f"Bad argument {arg!r}")
        size = 2 + len(words)
        data = struct.pack(f"{size}I", obj, (size * 4 << 16) | opcode, *words)
        if fds:
            ancillary = [
                (socket.SOL_SOCKET, socket.SCM_RIGHTS, struct.pack(f"{len(fds)}I", *fds))
            ]
            self.socket.sendmsg([data], ancillary)
        else:
            self.socket.sendall(data)

    def _read_message(self):
        """Read one message from the compositor."""
        while True:
            if len(self.buffer) >= 8:
                size = struct.unpack_from("I", self.buffer, 4)[0] >> 16
                if len(self.buffer) >= size:
                    message = self.buffer[:size]
                    self.buffer = self.buffer[size:]
                    obj, header = struct.unpack_from("II", message, 0)
                    return obj, header & 0xFFFF, message[8:]
            data, ancillary, _, _ = self.socket.recvmsg(8192, socket.CMSG_SPACE(16))
            if not data and not ancillary:
                raise ProtocolError("The compositor closed the connection")
            for level, kind, payload in ancillary:
                if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                    count = len(payload) // 4
                    self.pending_fds.extend(struct.unpack(f"{count}I", payload[: count * 4]))
            self.buffer += data

    def pump(self):
        """Read the events that the compositor has ready."""
        self.socket.settimeout(0.05)
        try:
            while True:
                obj, opcode, payload = self._read_message()
                if obj == self.display and opcode == 0:
                    raise ProtocolError(self._error(payload))
                self.events.append((obj, opcode, payload))
        except (TimeoutError, socket.timeout, BlockingIOError):
            pass
        finally:
            self.socket.settimeout(10)

    def _error(self, payload):
        """The message of a protocol error."""
        code = struct.unpack_from("I", payload, 4)[0]
        size = struct.unpack_from("I", payload, 8)[0]
        message = payload[12 : 12 + size].split(b"\0")[0].decode(errors="replace")
        return f"Wayland error {code}: {message}"

    def wait_event(self, interface, opcode, timeout=6):
        """Wait for one event of an interface."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for index, (obj, event, payload) in enumerate(self.events):
                if self.interfaces.get(obj) == interface and event == opcode:
                    return self.events.pop(index)
            self.pump()
        raise ProtocolError(f"No {interface} event {opcode}")

    def globals_of(self, interface):
        """The advertised globals of one interface."""
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            found = [name for name, (kind, _) in self.globals.items() if kind == interface]
            if found:
                return found
            self.pump()
            for obj, event, payload in self.events:
                if self.interfaces.get(obj) != "wl_registry" or event != REGISTRY_GLOBAL:
                    continue
                name = struct.unpack_from("I", payload)[0]
                size = struct.unpack_from("I", payload, 4)[0]
                start = 8
                kind = payload[start : start + size].split(b"\0")[0].decode()
                padded = (size + 3) // 4 * 4
                version = struct.unpack_from("I", payload, start + padded)[0]
                self.globals[name] = (kind, version)
        raise ProtocolError(f"No {interface} global")

    def bind(self, interface, version=None):
        """Bind one global and return the new object."""
        for name in self.globals_of(interface):
            _, offered = self.globals[name]
            new = self._create()
            self.request(
                self.registry,
                0,
                name,
                interface.encode(),
                min(version or offered, offered),
                new,
            )
            self.interfaces[new] = interface
            return new
        raise ProtocolError(f"No {interface} global")

    def close(self):
        self.socket.close()


class VirtualPointer:
    """A pointer that the compositor moves without a mouse."""

    def __init__(self, client):
        self.client = client
        seat = client.bind("wl_seat")
        manager = client.bind("zwlr_virtual_pointer_manager_v1")
        self.pointer = client._create()
        client.interfaces[self.pointer] = "zwlr_virtual_pointer_v1"
        client.request(manager, 0, seat, self.pointer)
        # The seat gets the pointer capability when the device exists. The
        # client needs the pointer of the seat to receive the enter and
        # the leave events.
        self._wait_for_pointer(seat)
        self.iface = client._create()
        client.interfaces[self.iface] = "wl_pointer"
        client.request(seat, 0, self.iface)

    def _wait_for_pointer(self, seat, timeout=6):
        """Wait for the seat to announce the pointer."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for index, (obj, event, payload) in enumerate(self.client.events):
                if obj != seat or event != SEAT_CAPABILITIES:
                    continue
                if struct.unpack_from("I", payload)[0] & POINTER_CAPABILITY:
                    return
            self.client.pump()
        raise ProtocolError("The seat has no pointer")

    def event(self, opcode, *args):
        self.client.request(self.pointer, opcode, int(time.monotonic() * 1000) & 0xFFFFFFFF, *args)
        self.client.request(self.pointer, 4)  # frame

    def move(self, x, y, width=1360, height=928):
        self.event(1, x, y, width, height)

    def button(self, pressed):
        self.event(2, BUTTON_LEFT, 1 if pressed else 0)


class Surface:
    """A mapped surface that can hold the pointer focus.

    A layer surface sits over the window of the application at a known
    place. The check uses it to take the pointer focus for the moment
    that the drag starts. The pointer leaves the surface on its own when
    it moves to the window of the application.
    """

    def __init__(self, client, width=64, height=64, layer=True, anchor=ANCHOR_TOP_LEFT):
        self.client = client
        self.width = width
        self.height = height
        compositor = client.bind("wl_compositor")
        self.surface = client._create()
        client.interfaces[self.surface] = "wl_surface"
        client.request(compositor, 0, self.surface)
        self.layer = None
        if layer:
            shell = client.bind("zwlr_layer_shell_v1")
            self.layer = client._create()
            client.interfaces[self.layer] = "zwlr_layer_surface_v1"
            client.request(shell, 0, self.layer, self.surface, 0, LAYER_OVERLAY, b"rterm-drop")
            client.request(self.layer, 0, width, height)
            client.request(self.layer, 1, anchor)
            client.request(self.layer, 2, 0)
            client.request(self.layer, 4, 0)
            client.request(self.surface, 6)
            # The compositor sends the size of the surface with the
            # configure event.
            _, _, payload = client.wait_event("zwlr_layer_surface_v1", LAYER_SURFACE_CONFIGURE)
            client.request(self.layer, 6, struct.unpack_from("I", payload)[0])
        size = width * height * 4
        self.fd = os.memfd_create("rterm-drag", 0)
        os.ftruncate(self.fd, size)
        self.map = mmap.mmap(self.fd, size)
        self.map[:] = b"\0" * size
        shm = client.bind("wl_shm")
        pool = client._create()
        client.interfaces[pool] = "wl_shm_pool"
        client.request(shm, 0, pool, ("fd", self.fd), size)
        self.buffer = client._create()
        client.interfaces[self.buffer] = "wl_buffer"
        client.request(pool, 0, self.buffer, 0, width, height, width * 4, 0)
        client.request(self.surface, 1, self.buffer, 0, 0)
        client.request(self.surface, 6)

    def close(self):
        """Release the buffer of the surface."""
        self.map.close()
        os.close(self.fd)


class FileDrag:
    """A data source that offers one file to another client."""

    def __init__(self, client, paths):
        self.client = client
        self.paths = paths
        manager = client.bind("wl_data_device_manager")
        seat = client.bind("wl_seat")
        self.device = client._create()
        client.interfaces[self.device] = "wl_data_device"
        client.request(manager, 1, self.device, seat)
        self.source = client._create()
        client.interfaces[self.source] = "wl_data_source"
        client.request(manager, 0, self.source)
        client.request(self.source, 0, b"text/uri-list")

    def start(self, surface, serial):
        """Begin the drag.

        The request carries the source, the surface where the drag
        starts, the icon surface and the serial of the event that
        started the drag.
        """
        self.client.request(self.device, 0, self.source, surface, 0, serial)

    def serve(self, timeout=6):
        """Answer the request of the compositor with the file list."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.client.pump()
            for index, (obj, event, payload) in enumerate(self.client.events):
                if obj != self.source:
                    continue
                if event == DATA_SOURCE_CANCELLED:
                    raise ProtocolError("The drag was cancelled")
                if event != DATA_SOURCE_SEND:
                    continue
                self.client.events.pop(index)
                fd = self.client.pending_fds.pop(0)
                # The list holds one URI per line. A path with a space
                # needs the percent encoding of a URI.
                listing = "".join(f"file://{quote(str(path))}\r\n" for path in self.paths)
                os.write(fd, listing.encode())
                os.close(fd)
                return
        seen = ", ".join(
            f"{self.client.interfaces.get(obj)}#{event}"
            for obj, event, _ in self.client.events
        )
        raise ProtocolError(f"The compositor did not ask for the file list. Events: {seen}")

    def close(self):
        """Destroy the data source."""
        self.client.request(self.source, 1)
