"""input.py SERIAL_LOG MONITOR_SOCKET -- the input for din2.exe, running in
VEILOS under QEMU (-serial file:SERIAL_LOG -monitor unix:MONITOR_SOCKET,...),
and the check of what it printed (the console goes to the serial log too).
Keys go through the emulated keyboard, movement through the PS/2 mouse."""
import re, socket, sys, time

LOG, MON = sys.argv[1:3]
s = socket.socket(socket.AF_UNIX)
s.connect(MON)
s.settimeout(5)


def reply():
    b = b''
    while not b.rstrip().endswith(b'(qemu)'):
        b += s.recv(65536)


reply()


def mon(cmd, pause=0.12):
    s.sendall(cmd.encode() + b'\n')
    reply()
    time.sleep(pause)


# mouse_button's bits: 1 left, 2 right, 4 middle.


def lines():
    text = open(LOG, 'rb').read().decode('utf-8', 'replace').replace('\r', '')
    text = text[text.rfind('din2.exe entry'):]
    return re.findall(r'^\[CONSOLE \d+\] (.*)$', text, re.M)


def wait(what, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        if any(l == what for l in lines()):
            return True
        time.sleep(0.05)
    print('no "%s"; the last lines:' % what, lines()[-4:])
    sys.exit(1)


KEYS = [('a', 0x1E), ('z', 0x2C), ('ret', 0x1C), ('kp_enter', 0x9C), ('ctrl', 0x1D), ('ctrl_r', 0x9D), ('shift_r', 0x36),
        ('right', 0xCD), ('up', 0xC8), ('delete', 0xD3), ('kp_4', 0x4B), ('num_lock', 0x45), ('pause', 0xC5), ('f12', 0x58),
        ('minus', 0x0C), ('esc', 0x01)]
wait('READY 1')
for name, _ in KEYS:
    mon('sendkey %s 60' % name)
wait('READY 2')
mon('sendkey shift-w-spc 1500')
wait('READY 2b')
wait('READY 3')
for k in 'qert':
    mon('sendkey %s 40' % k, 0.1)
MOVES = [(5, 3), (-40, 12), (100, -30), (7, 0), (0, 9)]
wait('READY 4')
for dx, dy in MOVES:
    mon('mouse_move %d %d' % (dx, dy), 0.06)
mon('mouse_move 0 0 1')
mon('mouse_move 0 0 1')
mon('mouse_move 0 0 -1')
mon('mouse_button 4')
mon('mouse_button 0')
wait('READY 5')
for _ in range(20):
    mon('mouse_move 100 -60', 0.03)
mon('mouse_button 1')
mon('mouse_button 0')
mon('mouse_button 2')
mon('mouse_button 0')
wait('READY 6')
mon('mouse_move -15 5')
wait('READY 7')
for k in ('g', 'h', 'esc'):
    mon('sendkey %s 60' % k)
wait('READY 8')
mon('sendkey meta_l-e 60')
wait('READY 9')
for k in ('b', 'f9'):
    mon('sendkey %s 60' % k)
wait('done')

got = lines()
bad = 0


def expect(what, ok):
    global bad
    print('%s: %s' % (what, 'ok' if ok else 'FAIL'))
    bad += not ok


def between(a, b):
    i = got.index(a)
    return got[i + 1:got.index(b, i)]


def events(part):
    return [(int(m[1], 16), m[2]) for m in (re.match(r'event 0x(\w+) (\w+)', l) for l in part) if m]


def moved(part):
    return next(tuple(int(v) for v in re.findall(r'-?\d+', l)[:3]) for l in part if l.startswith('moved'))


want = [(c, d) for _, c in KEYS for d in ('down', 'up')]
p = between('READY 1', 'READY 2')
expect('buffered keys, each down then up', events(p) == want)
expect('in order', 'in order: yes' in p)
expect('the window has its key messages too', 'window key messages: yes' in p)
expect('three keys at once', 'W, Shift and Space held, 3 keys in all' in got)
expect('all let go', 'all let go' in got)
p = between('READY 3', 'READY 4')
expect('a small buffer overflows', 'peek: overflow, 4' in p and 'read: overflow, 4' in p and 'again: 0x0, 0' in p)
p = between('READY 4', 'READY 5')
expect('no event without input', 'signalled with nothing new: no' in got)
expect('the event is signalled', 'signalled: yes' in p)
expect('buffered movement and wheel', moved(p) == (sum(m[0] for m in MOVES), sum(m[1] for m in MOVES), 120))
expect('middle button', events(p) == [(14, 'down'), (14, 'up')])
expect('one exclusive mouse at a time', 'a second exclusive: 0x80070005' in got)
p = between('READY 5', 'READY 6')
expect('movement past the edge, both buttons', 'moved 2000 -1200 0, buttons 3' in p)
expect('the pointer stayed, no clicks', 'pointer stayed: yes, clicks on the window: 0' in p)
expect('the pointer moves after', 'pointer moves again' in got)
p = between('READY 7', 'READY 8')
expect('exclusive keyboard', events(p) == [(k, d) for k in (0x22, 0x23, 0x01) for d in ('down', 'up')])
expect('no key messages', 'window key messages: 0, characters: 0' in p)
expect('lost behind another window', 'lost: 0x8007001e' in got and 'then: 0x8007000c' in got and 'acquire behind it: 0x80070005' in got)
p = between('READY 9', 'done')
expect('keys in the background', [e for e in events(p) if e[0] in (0x30, 0x43)] == [(k, d) for k in (0x30, 0x43) for d in ('down', 'up')])
sys.exit(bad != 0)
