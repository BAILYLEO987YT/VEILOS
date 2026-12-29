"""A USB mouse for QEMU that keeps to the boot protocol as real ones do.

QEMU's own usb-mouse sends its wheel whatever protocol it's told to use. Many
real mice send three bytes in the boot protocol, buttons and movement, as the
HID specification has it (appendix B.2), and the wheel only in their own
report format. This is one of those, plugged in over the usbredir protocol
(-device usb-redir; usbredirproto.h).
"""
import socket
import struct
import threading

HELLO, CONNECT, INTERFACES, ENDPOINTS = 0, 1, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS = 6, 7, 8
SET_ALT, GET_ALT, ALT_STATUS = 9, 10, 11
START_INTERRUPT, STOP_INTERRUPT, INTERRUPT_STATUS = 15, 16, 17
CONTROL, INTERRUPT = 100, 103
# The device's version, the endpoints' packet sizes, 64-bit packet numbers (from
# the hello on) and 32-bit bulk lengths: QEMU's xHCI wants the last three.
CAPS = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6
STALL = 4

# Its own format: report 1, five buttons, 12 bits of X and Y, the wheel.
REPORT = bytes.fromhex(
    "05010902a1010901a1008501050919012905150025019505750181029501750381010501"
    "0930093116 01f826ff07750c95028106 0938 1581257f750895018106c0c0".replace(" ", ""))
HID = struct.pack("<BBHBBBH", 9, 0x21, 0x111, 0, 1, 0x22, len(REPORT))
CONFIG = (struct.pack("<BBHBBBBB", 9, 2, 9 + 9 + 9 + 7, 1, 1, 0, 0xA0, 50)
          + bytes([9, 4, 0, 0, 1, 3, 1, 2, 0]) + HID + struct.pack("<BBBBHB", 7, 5, 0x81, 3, 8, 10))
DEVICE = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x110, 0, 0, 0, 8, 0x1209, 0x0001, 0x100, 0, 0, 0, 1)


class Mouse:
    def __init__(self, path):
        """`path`: a socket for QEMU's -chardev socket,path=... to connect to."""
        self.boot = False
        self.on = threading.Event()  # someone reads its reports
        self.lock = threading.Lock()
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(path)
        self.server.listen(1)
        threading.Thread(target=self.run, daemon=True).start()

    def send(self, kind, head, number=0, data=b""):
        with self.lock:
            self.s.sendall(struct.pack("<III" if kind == HELLO else "<IIQ", kind, len(head) + len(data), number) + head + data)

    def report(self, dx=0, dy=0, wheel=0, buttons=0):
        """`dy` down, `wheel` away from the user."""
        if self.boot:
            data = struct.pack("<Bbb", buttons, dx, dy)
        else:
            xy = dx & 0xFFF | (dy & 0xFFF) << 12
            data = bytes([1, buttons]) + xy.to_bytes(3, "little") + struct.pack("<b", wheel)
        self.send(INTERRUPT, struct.pack("<BBH", 0x81, 0, len(data)), data=data)

    def control(self, kind, request, value, length):
        """Data for the PC, or None: refused."""
        if (kind, request) == (0x80, 6):
            return {1: DEVICE, 2: CONFIG}.get(value >> 8)
        if (kind, request, value >> 8) == (0x81, 6, 0x22):
            return REPORT
        if (kind, request) == (0x21, 0x0B):  # SET_PROTOCOL
            self.boot = value == 0
            return b""
        if kind & 0x80:
            return bytes(length) if request == 0 else None  # GET_STATUS
        return b""

    def run(self):
        self.s = self.server.accept()[0]
        f = self.s.makefile("rb")
        self.send(HELLO, b"VEILOS rig".ljust(64, b"\0") + struct.pack("<I", CAPS))
        size, form = 12, "<III"  # of a packet's head: the hello's
        while len(head := f.read(size)) == size:
            kind, n, number = struct.unpack(form, head)
            size, form = 16, "<IIQ"
            body = f.read(n)
            if kind == HELLO:
                types, intervals, sizes = bytearray([255] * 32), bytearray(32), [0] * 32
                types[0] = types[16] = 0
                sizes[0] = sizes[16] = 8
                types[17], intervals[17], sizes[17] = 3, 10, 8  # endpoint 1, in
                one = lambda v: bytes([v]).ljust(32, b"\0")
                self.send(INTERFACES, struct.pack("<I", 1) + one(0) + one(3) + one(1) + one(2))
                self.send(ENDPOINTS, bytes(types) + bytes(intervals) + bytes(32) + struct.pack("<32H", *sizes))
                self.send(CONNECT, struct.pack("<BBBBHHH", 0, 0, 0, 0, 0x1209, 1, 0x100))
            elif kind in (SET_CONFIG, GET_CONFIG):
                self.send(CONFIG_STATUS, bytes([0, 1]), number)
            elif kind in (SET_ALT, GET_ALT):
                self.send(ALT_STATUS, bytes([0, 0, 0]), number)
            elif kind == START_INTERRUPT:
                self.send(INTERRUPT_STATUS, bytes([0, 0x81]), number)
                self.on.set()
            elif kind == STOP_INTERRUPT:
                self.on.clear()
                self.send(INTERRUPT_STATUS, bytes([0, 0x81]), number)
            elif kind == CONTROL:
                ep, request, rtype, _, value, index, length = struct.unpack("<BBBBHHH", body[:10])
                data = self.control(rtype, request, value, length)
                status = STALL if data is None else 0
                data = (data or b"")[:length]
                n = len(data) if rtype & 0x80 else length
                self.send(CONTROL, struct.pack("<BBBBHHH", ep, request, rtype, status, value, index, n), number, data)
