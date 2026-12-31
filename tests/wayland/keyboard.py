"""Exercise physical keys in the private Sway from harness.py.

wtype builds a keymap from the symbols it types. These tests need the actual
XKB key positions, lock state, composition and order of modifier releases.
"""
import ctypes
import os
import socket
import struct
import tempfile
import time
from contextlib import ExitStack, contextmanager

from harness import Failure, check, equal

xkb = ctypes.CDLL("libxkbcommon.so.0")
P, U, I, S = ctypes.c_void_p, ctypes.c_uint32, ctypes.c_int, ctypes.c_char_p


class Names(ctypes.Structure):
    _fields_ = [(n, S) for n in ("rules", "model", "layout", "variant", "options")]


for name, res, args in (
    ("xkb_context_new", P, [I]),
    ("xkb_context_unref", None, [P]),
    ("xkb_keymap_unref", None, [P]),
    ("xkb_state_unref", None, [P]),
    ("xkb_keymap_new_from_names", P, [P, ctypes.POINTER(Names), I]),
    ("xkb_keymap_get_as_string", P, [P, I]),
    ("xkb_state_new", P, [P]),
    ("xkb_state_update_key", I, [P, U, I]),
    ("xkb_state_serialize_mods", U, [P, I]),
    ("xkb_state_serialize_layout", U, [P, I]),
    ("xkb_keymap_key_by_name", U, [P, S]),
):
    f = getattr(xkb, name)
    f.restype, f.argtypes = res, args


@contextmanager
def keyboard(desk, layout="us", variant=""):
    with ExitStack() as resources:
        yield _Keyboard(desk, resources, layout, variant)


class _Keyboard:
    def __init__(self, desk, resources, layout, variant):
        self.sock = resources.enter_context(socket.socket(socket.AF_UNIX))
        self.sock.settimeout(5)
        self.sock.connect(str(desk.display))
        cred = self.sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
        equal(struct.unpack("3i", cred)[0], desk.sway, "Private keyboard compositor")

        ctx = xkb.xkb_context_new(0)
        check(ctx, "Could not initialize XKB")
        resources.callback(xkb.xkb_context_unref, ctx)
        names = Names(b"evdev", b"pc105", layout.encode(), variant.encode(), b"")
        self.map = xkb.xkb_keymap_new_from_names(ctx, ctypes.byref(names), 0)
        check(self.map, f"No XKB keymap for {layout} {variant}")
        resources.callback(xkb.xkb_keymap_unref, self.map)
        self.state = xkb.xkb_state_new(self.map)
        check(self.state, "No XKB keyboard state")
        resources.callback(xkb.xkb_state_unref, self.state)
        raw = xkb.xkb_keymap_get_as_string(self.map, 1)
        check(raw, "Could not serialize XKB keymap")
        try:
            text = ctypes.string_at(raw) + bytes(1)
        finally:
            ctypes.CDLL(None).free(P(raw))

        # Bind only the seat and virtual keyboard extension. All wire
        # messages consist of native-endian 32-bit words, with arrays padded.
        self.buf = b""
        self.send(1, 1, struct.pack("<I", 2))  # get_registry -> 2
        self.send(1, 0, struct.pack("<I", 3))  # sync -> 3
        found = {}
        while True:
            obj, op, body = self.event()
            if obj == 2 and op == 0:
                gid, n = struct.unpack_from("<II", body)
                iface = body[8:8 + n - 1].decode()
                found[iface] = gid
            elif obj == 3:
                break
        for new, iface in ((4, "wl_seat"), (5, "zwp_virtual_keyboard_manager_v1")):
            s = iface.encode() + b"\0"
            pad = s + b"\0" * (-len(s) % 4)
            self.send(2, 0, struct.pack("<II", found[iface], len(s)) + pad + struct.pack("<II", 1, new))
        self.send(5, 0, struct.pack("<II", 4, 6))  # create_virtual_keyboard(seat, 6)
        with tempfile.TemporaryFile() as f:
            f.write(text)
            f.flush()
            self.send(6, 0, struct.pack("<II", 1, len(text)), f.fileno())
        self.mods()
        self.sync()

    def send(self, obj, op, body, fd=None):
        data = struct.pack("<II", obj, (8 + len(body)) << 16 | op) + body
        if fd is None:
            self.sock.sendall(data)
        else:
            n = socket.send_fds(self.sock, [data], [fd])
            self.sock.sendall(data[n:])

    def event(self):
        def need(n):
            while len(self.buf) < n:
                chunk = self.sock.recv(65536)
                if not chunk:
                    raise RuntimeError("compositor closed the connection")
                self.buf += chunk
        need(8)
        obj, word = struct.unpack_from("<II", self.buf)
        check(word >> 16 >= 8, "Short Wayland message")
        need(word >> 16)
        body, self.buf = self.buf[8:word >> 16], self.buf[word >> 16:]
        if obj == 1 and word & 0xFFFF == 0:
            raise RuntimeError(f"protocol error {body!r}")
        return obj, word & 0xFFFF, body

    def sync(self):
        self.sid = getattr(self, "sid", 6) + 1
        self.send(1, 0, struct.pack("<I", self.sid))
        while self.event()[0] != self.sid:
            pass

    def mods(self):
        m = [xkb.xkb_state_serialize_mods(self.state, 1 << i) for i in range(3)]
        self.send(6, 2, struct.pack("<4I", *m, xkb.xkb_state_serialize_layout(self.state, 1 << 7)))

    def key(self, name, down):
        code = xkb.xkb_keymap_key_by_name(self.map, name.encode())
        check(8 <= code < 0xFFFFFFFF, f"XKB has no {name} key")
        t = int(time.monotonic() * 1000) & 0xFFFFFFFF
        self.send(6, 1, struct.pack("<III", t, code - 8, int(down)))
        xkb.xkb_state_update_key(self.state, code, int(down))
        self.mods()
        self.sync()

    def chord(self, spec, gap=0.004):
        """Press the keys in sequence, then release them in reverse order.
        A trailing `/` releases left to right instead, so modifiers go up first."""
        keys = spec.rstrip("/").split("+")
        for k in keys:
            self.key(k, True)
            time.sleep(gap)
        for k in keys if spec.endswith("/") else reversed(keys):
            self.key(k, False)
            time.sleep(gap)


# Synchronize on a status response after the program has entered raw mode
# and the terminal has processed all its requests.
RECORDER = r"""
import os, sys, tty
tty.setraw(0)
os.write(1, sys.argv[1].encode() + b'\x1b[5n')
with open(os.environ['MT_DIR'] + '/input', 'wb', buffering=0) as out:
    while data := os.read(0, 4096):
        out.write(data)
"""


def exercise(desk, setup, cases, layout="us", variant="", reply=""):
    """Compare the entire PTY stream, including unexpected releases."""
    with keyboard(desk, layout, variant) as device:
        program = ["--", "/usr/bin/python3", "-I", "-S", "-c", RECORDER, setup]
        app = desk.app(command=program, attach_keyboard=False)
        try:
            app.wait_main()
            path = app.dir / "input"
            expected = reply.encode() + b"\x1b[0n"
            desk.until("the status response", lambda: path.exists() and path.stat().st_size >= len(expected))
            equal(path.read_bytes(), expected, "Ready for keyboard input")
            for chord, result in cases:
                device.chord(chord)
                expected += result.encode()
            detail = f"Keyboard input with {layout} {variant} {setup!r}"
            try:
                desk.until("the expected keyboard events", lambda: path.stat().st_size >= len(expected))
            except Failure:
                equal(path.read_bytes(), expected, detail)
                raise
            time.sleep(0.1)
            equal(path.read_bytes(), expected, detail)
        finally:
            app.stop()
