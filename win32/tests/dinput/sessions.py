"""sessions.py SERIAL_LOG MONITOR_SOCKET -- din3.exe in two sessions, in
VEILOS under QEMU (as input.py): nothing typed before a program first asks,
before the screen was locked, on the lock screen, or by the user before may
be read.

The disk needs din3.exe in /tests and two accounts without a password:
`tester`, signed in automatically, whose user.vsh is
    on_event start { launch("terminal"); };
and
`other`, whose user.vsh is
    on_event start { open("/tests/din3.exe"); };"""
import re, socket, sys, time

LOG, MON = sys.argv[1:3]
s = socket.socket(socket.AF_UNIX)
s.connect(MON)
s.settimeout(5)
NAMES = {'/': 'slash', '.': 'dot', '\n': 'ret', ' ': 'spc'}


def reply():
    b = b''
    while not b.rstrip().endswith(b'(qemu)'):
        b += s.recv(65536)


reply()


def mon(cmd, pause=0.15):
    s.sendall(cmd.encode() + b'\n')
    reply()
    time.sleep(pause)


def typed(text):
    for c in text:
        mon('sendkey %s 50' % NAMES.get(c, c))


def log():
    return open(LOG, 'rb').read().decode('utf-8', 'replace').replace('\r', '')


def wait(rx, times=1, seconds=25):
    end = time.time() + seconds
    while time.time() < end:
        if len(re.findall(rx, log(), re.M)) >= times:
            return
        time.sleep(0.05)
    print('no "%s"' % rx)
    sys.exit(1)


CON = r'^\[CONSOLE \d+\] '
time.sleep(4)
# The terminal, in the top left, in front.
mon('mouse_move -200 -200', 0.5)
mon('mouse_button 1')
mon('mouse_button 0', 0.5)
typed('hj')
mon('sendkey backspace 50')
mon('sendkey backspace 50')
typed('run /tests/din3.exe\n')
wait(CON + 'READY$')
typed('k')
mon('mouse_move 9 9')
mon('sendkey meta_l-l 100', 2)
wait(r'locked the screen')
for i in range(6):
    mon('mouse_move %d 5' % (3 + i))
mon('sendkey ret 60', 4)
mon('sendkey f9 400')
wait(CON + 'done$')
time.sleep(1)
typed('logout\n')
wait(r'signed out')
time.sleep(3)
# The tiles: `tester`, last signed in, then `other`.
mon('sendkey right 60', 1)
mon('sendkey ret 60', 1)
mon('sendkey ret 60') # no password
wait(CON + 'READY$', 2)
# More than the log holds (1024).
for i in range(1500):
    mon('mouse_move %d 0' % (3 if i % 2 else -3), 0.004)
time.sleep(1)
mon('sendkey f9 400')
wait(CON + 'done$', 2)

bad = 0
for user, part in zip(('tester', 'other'), re.split(CON + 'done$', log(), flags=re.M)):
    got = {m[1]: (m[2].split(), *map(int, m.groups()[2:]))
           for m in re.finditer(CON + r'(.+?): pressed(.*); keys (\d+), mouse (\d+), lost (\d+), read (\d+) of (\d+)$', part, re.M)}
    for what, (codes, keys, mouse, lost, read, of) in got.items():
        if what not in ('since the start', '1000 back, later'):
            ok = codes == [] and mouse == lost == read == 0
        elif user == 'tester':
            # F9 alone. What came before the lock is gone, and counted: k
            # down, k up, a movement, the Windows key (L is the shortcut's).
            ok = codes == ['43'] and mouse == 0 and lost == 4
        elif what == 'since the start':
            # The log's last 1024, and each one before them counted.
            ok = codes == ['43'] and read == 1024 and lost > 0
        else:
            ok = codes == ['43'] and read == 1000 and lost == 0
        if what == 'since the start':
            ok = ok and read + lost == of
        bad += not ok
        print('%s, %s: %s (keys %s, mouse %d, lost %d, read %d)' % (user, what, 'ok' if ok else 'WRONG', ' '.join(codes) or 'none', mouse, lost, read))
    bad += len(got) != 6
print('FAILED' if bad else 'passed')
sys.exit(bad != 0)
