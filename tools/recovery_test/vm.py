"""QEMU harness: VM(name, fw, disk) with QMP keys/screenshots, serial waits, gdb-stub fault injection."""
import json, os, re, shutil, socket, struct, subprocess, time
HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
# Disks, drivers and output go here, outside the repository.
S = os.environ['VEILOS_TEST_DIR']
R = os.environ.get('VKERN', S+'/base')
OUT = S + '/out'; os.makedirs(OUT, exist_ok=True)

KEYS = {' ': 'spc', '/': 'slash', '.': 'dot', '-': 'minus', '\n': 'ret', '=': 'equal', ',': 'comma', '_': 'shift-minus', ':': 'shift-semicolon'}

class VM:
    def __init__(self, name, fw, disk, extra=(), smp=2, usbkbd=False, gdb=False, snapshot=False):
        self.name, self.fw = name, fw
        d = f'{OUT}/{name}'; os.makedirs(d, exist_ok=True); self.d = d
        self.serial = f'{d}/serial.log'
        if os.path.exists(self.serial): os.remove(self.serial)
        self.qmp_path = f'{d}/qmp.sock'
        if os.path.exists(self.qmp_path): os.remove(self.qmp_path)
        a = ['qemu-system-x86_64', '-cpu', 'qemu64', '-smp', str(smp), '-m', '1G', '-accel', 'tcg,thread=multi',
             '-vga', 'std', '-display', 'none',
             '-drive', f'id=disk,file={disk},if=none,format={"qcow2" if disk.endswith("qcow2") else "raw"}' + (',snapshot=on' if snapshot else ''),
             '-device', 'ahci,id=ahci', '-device', 'ide-hd,drive=disk,bus=ahci.0,bootindex=0',
             '-netdev', 'user,id=net0', '-device', 'virtio-net-pci,netdev=net0',
             '-serial', f'file:{self.serial}', '-qmp', f'unix:{self.qmp_path},server,nowait']
        if fw == 'uefi':
            v = f'{d}/vars.fd'
            if not os.path.exists(v): shutil.copy('/usr/share/OVMF/OVMF_VARS_4M.fd', v)
            a += ['-drive', 'if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd', '-drive', f'if=pflash,format=raw,file={v}']
        if usbkbd: a += ['-M', 'pc,i8042=off', '-device', 'qemu-xhci,id=x', '-device', 'usb-kbd,bus=x.0']
        self.gdbsock = f'{d}/gdb.sock'
        if gdb:
            if os.path.exists(self.gdbsock): os.remove(self.gdbsock)
            a += ['-chardev', f'socket,path={self.gdbsock},server=on,wait=off,id=gdb0', '-gdb', 'chardev:gdb0', '-S']
        a += list(extra)
        self.t0 = time.time()
        self.p = subprocess.Popen(a, stdout=open(f'{d}/qemu.out', 'w'), stderr=subprocess.STDOUT)
        for _ in range(100):
            try:
                self.s = socket.socket(socket.AF_UNIX); self.s.connect(self.qmp_path); break
            except OSError: time.sleep(0.1)
        self.f = self.s.makefile('rw'); self.f.readline(); self.cmd('qmp_capabilities')
        self.pos = 0
    def cmd(self, c, **k):
        self.f.write(json.dumps({'execute': c, 'arguments': k}) + '\n'); self.f.flush()
        while True:
            r = json.loads(self.f.readline())
            if 'return' in r or 'error' in r: return r
    def log(self): 
        return open(self.serial, errors='replace').read() if os.path.exists(self.serial) else ''
    def wait(self, rx, timeout=60, new=True):
        """Wait for rx in the serial output after the last match."""
        end = time.time() + timeout
        while time.time() < end:
            m = re.search(rx, self.log()[self.pos if new else 0:])
            if m:
                if new: self.pos += m.end()
                return m
            if self.p.poll() is not None:
                m = re.search(rx, self.log()[self.pos if new else 0:]); return m
            time.sleep(0.1)
        return None
    def key(self, k, hold=60):
        self.cmd('send-key', keys=[{'type': 'qcode', 'data': x} for x in k.split('-')], **{'hold-time': hold}); time.sleep(hold/1000 + 0.06)
    def text(self, t):
        for c in t:
            self.key(KEYS.get(c) or (('shift-' + c.lower()) if c.isupper() else c))
    def hold(self, q, down):
        self.cmd('input-send-event', events=[{'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': q}}}])
    def click(self, x, y, w, h): pass
    def shot(self, n):
        p = f'{self.d}/{n}.png'; self.cmd('screendump', filename=p, format='png'); time.sleep(0.2); return p
    def reset(self): self.cmd('system_reset')
    def kill(self):
        try: self.cmd('quit')
        except Exception: pass
        try: self.p.wait(10)
        except Exception: self.p.kill(); self.p.wait()

class Gdb:
    """Just enough of the remote protocol: hw breakpoints, memory writes, continue."""
    def __init__(self, vm):
        self.s = socket.socket(socket.AF_UNIX); self.s.connect(vm.gdbsock); self.b = b''
    def send(self, c):
        self.s.sendall(b'$' + c.encode() + b'#%02x' % (sum(c.encode()) & 255))
    def recv(self, timeout=60):
        self.s.settimeout(timeout)
        while True:
            m = re.search(rb'\$([^#]*)#..', self.b)
            if m:
                self.b = self.b[m.end():]; self.s.sendall(b'+'); return m.group(1).decode()
            self.b += self.s.recv(4096)
    def rq(self, c, timeout=20): self.send(c); return self.recv(timeout)
    def cont(self): self.send('c')
    def detach(self): self.send('D'); time.sleep(0.2); self.s.close()
    def inject(self, addr, code, timeout=60):
        """Run to addr, overwrite the instruction there with `code`, go on."""
        assert self.rq('Z1,%x,1' % addr) == 'OK'
        self.cont(); r = self.recv(timeout)
        self.rq('z1,%x,1' % addr)
        w = self.rq('M%x,%x:%s' % (addr, len(code), code.hex())); assert w == 'OK', w
        self.detach(); return r
UD2 = b'\x0f\x0b'; SPIN = b'\xeb\xfe'

def sym(pattern):
    nm = getattr(sym, 'nm', None)
    if nm is None:
        nm = sym.nm = subprocess.run(['nm', '-C', R + '/VEIL-OS'], capture_output=True, text=True).stdout.splitlines()
    m = [l for l in nm if re.search(r' [tT] ' + pattern, l)]
    assert m, pattern
    return int(m[0].split()[0], 16)

def overlay(name, base):
    p = f'{OUT}/{name}.qcow2'
    if os.path.exists(p): os.remove(p)
    subprocess.run(['qemu-img', 'create', '-q', '-f', 'qcow2', '-F', 'qcow2' if base.endswith('qcow2') else 'raw', '-b', base, p], check=True)
    return p
