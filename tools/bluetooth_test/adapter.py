"""A made-up USB Bluetooth adapter with made-up devices around it, for QEMU:

    a = Adapter("/tmp/bt"); a.start()
    qemu ... -device qemu-xhci -chardev socket,id=bt,path=/tmp/bt -device usb-redir,chardev=bt

QEMU's usb-redir device gives the guest whatever USB device the other end of
its socket describes (usbredirproto.h, version 0.7). This end is a plain
adapter (class E0/01/01): HCI commands on endpoint 0, events on 0x81, ACL data
on 0x82 and 0x02. So VEILOS's own USB and Bluetooth drivers run unchanged.

A device (`Device`) pairs by Secure Simple Pairing, keeps its link key, and,
if it is an audio sink, answers L2CAP and AVDTP and counts the SBC packets it
is sent. Set `on`, `key` or `sound` from outside to have it off, forgetful or
unwilling."""
import heapq, os, select, socket, struct, threading, time

HELLO, CONNECT, DISCONNECT, RESET, INTERFACES, ENDPOINTS, SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = range(12)
START_INTERRUPT, STOP_INTERRUPT, INTERRUPT_STATUS, CANCEL = 15, 16, 17, 21
CONTROL, BULK, INTERRUPT = 100, 101, 103
CAPS = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6  # the device's version, endpoints' packet sizes, 64-bit ids, 32-bit lengths
DEVICE = bytes([18, 1, 0, 2, 0xE0, 1, 1, 64, 0x12, 0x0A, 1, 0, 0, 1, 0, 0, 0, 1])
CONFIG = bytes([9, 2, 39, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 3, 0xE0, 1, 1, 0,
                7, 5, 0x81, 3, 16, 0, 1, 7, 5, 0x82, 2, 64, 0, 0, 7, 5, 0x02, 2, 64, 0, 0])
OWN = bytes([0x11, 0x22, 0x33, 0x44, 0x55, 0x66])


class Device:
    def __init__(self, name, address, kind, code=None, says_name=True):
        """`code`: it has a display, and shows this number while pairing.
        `says_name`: its name comes with what a search finds."""
        self.name, self.kind, self.code, self.says_name = name, kind, code, says_name
        self.address = bytes.fromhex(address.replace(":", ""))[::-1]
        self.on, self.sound, self.key = True, True, None
        self.handle, self.channels, self.stream = None, {}, "idle"
        self.packets, self.bad = 0, 0

    def dropped(self):
        self.handle, self.channels, self.stream = None, {}, "idle"


class Adapter(threading.Thread):
    def __init__(self, path, devices, search=6.0):
        super().__init__(daemon=True)
        self.devices, self.search = devices, search
        self.log, self.timers, self.n = [], [], 0
        self.events, self.acl, self.waiting = [], [], []
        self.polled = self.asking = False
        self.inquiry = 0
        self.part = b""
        if os.path.exists(path):
            os.remove(path)
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(path)
        self.server.listen(1)

    # -- usbredir ----------------------------------------------------

    def put(self, kind, body, id=0):
        # (The two hellos come before the ids are 64 bits.)
        self.s.sendall(struct.pack("<III" if kind == HELLO else "<IIQ", kind, len(body), id) + body)

    def read(self, n):
        out = b""
        while len(out) < n:
            got = self.s.recv(n - len(out))
            if not got:
                raise EOFError
            out += got
        return out

    def later(self, seconds, what):
        self.n += 1
        heapq.heappush(self.timers, (time.monotonic() + seconds, self.n, what))

    def run(self):
        self.s = self.server.accept()[0]
        self.put(HELLO, b"made-up adapter".ljust(64, b"\0") + struct.pack("<I", CAPS))
        ids = "<III"
        try:
            while True:
                wait = max(0, self.timers[0][0] - time.monotonic()) if self.timers else None
                if select.select([self.s], [], [], wait)[0]:
                    kind, length, id = struct.unpack(ids, self.read(struct.calcsize(ids)))
                    ids = "<IIQ"
                    self.took(kind, id, self.read(length))
                while self.timers and self.timers[0][0] <= time.monotonic():
                    heapq.heappop(self.timers)[2]()
        except (EOFError, ConnectionError):
            pass

    def took(self, kind, id, b):
        if kind == HELLO:
            each = lambda v: bytes([v]).ljust(32, b"\0")
            self.put(INTERFACES, struct.pack("<I", 1) + bytes(32) + each(0xE0) + each(1) + each(1))
            types, sizes = bytearray(b"\xff" * 32), [0] * 32
            for at, t, size in ((0, 0, 64), (16, 0, 64), (2, 2, 64), (17, 3, 16), (18, 2, 64)):  # OUT 0-15, IN 16-31
                types[at], sizes[at] = t, size
            self.put(ENDPOINTS, bytes(types) + bytes([1] * 32) + bytes(32) + struct.pack("<32H", *sizes))
            self.put(CONNECT, struct.pack("<BBBBHHH", 1, 0xE0, 1, 1, 0x0A12, 1, 0x0100))
        elif kind == SET_CONFIG:
            self.put(CONFIG_STATUS, bytes([0, b[0]]), id)
        elif kind == GET_CONFIG:
            self.put(CONFIG_STATUS, bytes([0, 1]), id)
        elif kind in (SET_ALT, GET_ALT):
            self.put(ALT_STATUS, bytes([0, b[0], 0]), id)
        elif kind == START_INTERRUPT:
            self.polled = True
            self.put(INTERRUPT_STATUS, bytes([0, b[0]]), id)
            self.flush()
        elif kind == STOP_INTERRUPT:
            self.polled = False
            self.put(INTERRUPT_STATUS, bytes([0, b[0]]), id)
        elif kind == CANCEL:
            if id in self.waiting:
                self.waiting.remove(id)
                self.put(BULK, struct.pack("<BBHIH", 0x82, 1, 0, 0, 0), id)
        elif kind == CONTROL:
            ep, request, rtype, _, value, index, length = struct.unpack("<BBBBHHH", b[:10])
            data, status, answer = b[10:], 0, b""
            if rtype == 0x80 and request == 6:
                answer = {1: DEVICE, 2: CONFIG}.get(value >> 8, b"")[:length]
                status = 0 if answer else 4
            elif rtype == 0x20:
                self.later(0, lambda: self.command(data))
            self.put(CONTROL, struct.pack("<BBBBHHH", ep, request, rtype, status, value, index, len(answer) if rtype & 0x80 else length) + answer, id)
        elif kind == BULK:
            ep, _, length, _, _ = struct.unpack("<BBHIH", b[:10])
            if ep & 0x80:
                self.waiting.append(id)
                self.flush()
            else:
                self.put(BULK, struct.pack("<BBHIH", ep, 0, length, 0, 0), id)
                self.data(b[10:])

    def flush(self):
        """Events in pieces of 16 bytes and data in pieces of 64, as
        endpoints that size carry them."""
        while self.polled and self.events:
            e = self.events.pop(0)
            for at in range(0, len(e), 16):
                piece = e[at:at + 16]
                self.put(INTERRUPT, struct.pack("<BBH", 0x81, 0, len(piece)) + piece)
        while self.waiting and self.acl:
            piece, rest = self.acl[0][:64], self.acl[0][64:]
            self.acl[:1] = [rest] if rest else []
            self.put(BULK, struct.pack("<BBHIH", 0x82, 0, len(piece), 0, 0) + piece, self.waiting.pop(0))

    # -- HCI ----------------------------------------------------------

    def event(self, code, body):
        self.events.append(bytes([code, len(body)]) + body)
        self.flush()

    def note(self, text):
        self.log.append((time.monotonic(), text))

    def said(self, text):
        return any(text in t for _, t in list(self.log))

    def at(self, address):
        return next((d for d in self.devices if d.address == address), None)

    def on_handle(self, h):
        return next((d for d in self.devices if d.handle == h), None)

    def command(self, b):
        op, p = struct.unpack("<H", b[:2])[0], b[3:]
        done = lambda *r: self.event(0x0E, struct.pack("<BH", 1, op) + bytes(r))
        begun = lambda status=0: self.event(0x0F, struct.pack("<BBH", status, 1, op))
        if op == 0x0401:
            begun()
            self.note("search")
            self.inquiry += 1
            mine = self.inquiry
            for i, d in enumerate(d for d in self.devices if d.on and d.handle is None):
                self.later(0.5 + i * 0.4, lambda d=d: self.inquiry == mine and self.found(d))
            self.later(self.search, lambda: self.inquiry == mine and (self.note("search ended"), self.event(1, b"\0")))
        elif op == 0x0402:
            self.note("search cancelled")
            self.inquiry += 1
            done(0)
        elif op == 0x0405:
            begun()
            d = self.at(p[:6])
            if d and d.on:
                self.later(0.6, lambda: self.connected(d))
            else:
                self.later(1.5, lambda: self.event(3, b"\x04\0\0" + p[:6] + b"\x01\0"))
        elif op == 0x0406:
            begun()
            h = struct.unpack("<H", p[:2])[0]
            self.later(0.1, lambda: self.drop(self.on_handle(h), 0x16))
        elif op == 0x0419:
            begun()
            d = self.at(p[:6])
            self.later(0.4, lambda: self.event(7, b"\0" + p[:6] + d.name.encode().ljust(248, b"\0")) if d and d.on else self.event(7, b"\x04" + p[:6] + bytes(248)))
        elif op == 0x0411:
            begun()
            self.event(0x17, self.on_handle(struct.unpack("<H", p[:2])[0]).address)
        elif op == 0x040B:
            done(0, *p[:6])
            d = self.at(p[:6])
            self.authenticated(d, 0 if d.key == p[6:22] else 6)
        elif op == 0x040C:
            done(0, *p[:6])
            self.event(0x31, p[:6])
        elif op == 0x042B:
            done(0, *p[:6])
            d = self.at(p[:6])
            self.event(0x32, d.address + bytes([1 if d.code else 3, 0, 5 if d.code else 4]))
            self.event(0x33, d.address + struct.pack("<I", d.code or 0))
        elif op in (0x042C, 0x042D):
            done(0, *p[:6])
            d = self.at(p[:6])
            if op == 0x042C:
                d.key = os.urandom(16)
                self.note("paired " + d.name)
                self.event(0x36, b"\0" + d.address)
                self.event(0x18, d.address + d.key + b"\x04")
                self.authenticated(d, 0)
            else:
                self.note("refused " + d.name)
                self.event(0x36, b"\x05" + d.address)
                self.authenticated(d, 5)
        elif op == 0x0413:
            begun()
            self.event(8, b"\0" + p[:2] + b"\x01")
        elif op == 0x1001:
            done(0, 8, 0, 0, 8, 10, 0, 0, 0)
        elif op == 0x1009:
            done(0, *OWN)
        elif op == 0x1005:
            done(0, *struct.pack("<HBHH", 1021, 64, 8, 8))
        elif op == 0xFC05:
            done(1)
        elif op in (0x1405, 0x1403):
            done(0, *p[:2], 0xF0 if op == 0x1405 else 255)
        elif op == 0x1401:
            done(0, *p[:2], 0, 0)
        else:
            done(0, *p[:2])

    def found(self, d):
        name = d.name.encode()
        data = (bytes([len(name) + 1, 9]) + name if d.says_name else b"").ljust(240, b"\0")
        self.event(0x2F, b"\x01" + d.address + b"\x01\0" + struct.pack("<I", d.kind)[:3] + b"\0\0" + bytes([0xC4]) + data)

    def connected(self, d):
        d.handle = 0x40 + self.devices.index(d)
        self.note("connected " + d.name)
        self.event(3, b"\0" + struct.pack("<H", d.handle) + d.address + b"\x01\0")

    def authenticated(self, d, status):
        self.event(6, bytes([status]) + struct.pack("<H", d.handle))

    def drop(self, d, reason=0x13):
        """Its connection ends (0x13: it left by itself)."""
        if d and d.handle is not None:
            h = d.handle
            d.dropped()
            self.note("disconnected " + d.name)
            self.event(5, b"\0" + struct.pack("<H", h) + bytes([reason]))

    # -- L2CAP and AVDTP ----------------------------------------------

    def data(self, b):
        h, n = struct.unpack("<HH", b[:4])
        self.event(0x13, b"\x01" + struct.pack("<HH", h & 0xFFF, 1))
        d = self.on_handle(h & 0xFFF)
        self.part = self.part + b[4:4 + n] if h >> 12 & 3 == 1 else b[4:4 + n]
        if d is None or len(self.part) < 4 or len(self.part) < 4 + struct.unpack("<H", self.part[:2])[0]:
            return
        cid, p = struct.unpack("<H", self.part[2:4])[0], self.part[4:]
        if cid == 1:
            self.signal(d, p)
        elif cid in d.channels:
            theirs, order = d.channels[cid]
            if order == 0:
                self.avdtp(d, theirs, p)
            else:
                d.packets += 1
                # RTP version 2, a payload, and an SBC frame where it starts.
                if d.stream != "streaming" or p[0] != 0x80 or p[13] != 0x9C:
                    d.bad += 1

    def send(self, d, cid, p):
        self.acl.append(struct.pack("<HHHH", d.handle | 2 << 12, len(p) + 4, len(p), cid) + p)
        self.flush()

    def signal(self, d, p):
        code, id, n = struct.unpack("<BBH", p[:4])
        q = p[4:4 + n]
        say = lambda c, i, body: self.send(d, 1, struct.pack("<BBH", c, i, len(body)) + body)
        if code == 2:
            psm, theirs = struct.unpack("<HH", q)
            ours = 0x50 + len(d.channels)
            if psm != 0x19:
                return say(3, id, struct.pack("<HHHH", 0, theirs, 2, 0))
            d.channels[ours] = (theirs, len(d.channels))
            say(3, id, struct.pack("<HHHH", ours, theirs, 0, 0))
            say(4, 9, struct.pack("<HHBBH", theirs, 0, 1, 2, 672))
        elif code == 4:
            ours = struct.unpack("<H", q[:2])[0]
            say(5, id, struct.pack("<HHH", d.channels[ours][0], 0, 0))
        elif code == 6:
            say(7, id, q)
            d.channels.pop(struct.unpack("<H", q[:2])[0], None)

    def avdtp(self, d, cid, p):
        label, what = p[0] & 0xF0, p[1]
        yes = lambda body=b"": self.send(d, cid, bytes([label | 2, what]) + body)
        no = lambda why: self.send(d, cid, bytes([label | 3, what, why]))
        step = {3: ("idle", "configured"), 6: ("configured", "open"), 7: ("open", "streaming"), 9: ("streaming", "open")}
        if what == 1:
            yes(bytes([1 << 2, 0x08]) if d.sound else bytes([1 << 2, 0x00]))
        elif what == 2:
            yes(bytes([1, 0, 7, 6, 0, 0, 0xFF, 0xFF, 2, 53]))
        elif what in step:
            if d.stream != step[what][0]:
                return no(0x31)  # BAD_STATE
            d.stream = step[what][1]
            self.note("%s %s" % (d.stream, d.name))
            yes()
        elif what == 8:
            d.stream = "idle"
            yes()
        else:
            self.send(d, cid, bytes([label | 1, what]))
