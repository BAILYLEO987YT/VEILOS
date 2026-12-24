import sys, threading, concurrent.futures as cf; from vm import *
def off(fw,img):
    if fw=='bios': return struct.unpack('<I',open(img,'rb').read(512)[446+32+8:446+32+12])[0]*512  # slot 3
    d=open(img,'rb').read(40*512)
    for i in range(128):
        e=d[1024+i*128:1024+(i+1)*128]
        if len(e)==128 and e[:16]==__import__('uuid').UUID('700EFA60-219D-4B2F-9F39-B2EA24D56442').bytes_le: return struct.unpack('<Q',e[32:40])[0]*512
def put(img,fw,files,rm=()):
    o=off(fw,img)
    for p,b in files.items():
        # Edited by a test: as written by hand, without the checksum (security::kept).
        if p.endswith('.vdb'): b=re.sub(rb'(?m)^@crc=.*\n',b'',b)
        t=f'{img}.tmp'; open(t,'wb').write(b)
        parts=p.strip('/').split('/')[:-1]
        for i in range(len(parts)): subprocess.run(['mmd','-D','s','-i',f'{img}@@{o}','::/'+'/'.join(parts[:i+1])],capture_output=True)
        r=subprocess.run(['mcopy','-o','-i',f'{img}@@{o}',t,'::'+p],capture_output=True,text=True); assert r.returncode==0,(p,r.stderr); os.remove(t)
    for p in rm: subprocess.run(['mdel','-i',f'{img}@@{o}','::'+p],check=True)
def get(img,fw,p):
    r=subprocess.run(['mcopy','-n','-i',f'{img}@@{off(fw,img)}','::'+p,'-'],capture_output=True); return r.stdout if r.returncode==0 else None
STO=REPO+'/storage/'
sh=open(STO+'SHELL.VSH','rb').read(); cfgv=open(STO+'config.vsh','rb').read()
G=bytes((i*73+11)&255 for i in range(3000))
cover=b'set SHELL = "/COVER.VSH";\n'
COVER=b'var C: element.panel = { x: 0, y: 0, width: 4000, height: 4000, bg: #000000, z: 999 };\non_event start { add element.panel(C); };\n'
D=lambda n:{'/etc/signin/%s.sys'%n:open(f'{S}/drv/{n}.sys','rb').read(),'/etc/signin/methods.vdb':b'%s.sys|x\n'%n.encode()}
CASES={
 'config-syntax':dict(files={'/config.vsh':b'set SHELL = = = {{{'}), 'config-binary':dict(files={'/config.vsh':G}), 'config-missing':dict(rm=['/config.vsh']),
 'shell-syntax':dict(files={'/SHELL.VSH':sh[:9000]}), 'shell-missing':dict(rm=['/SHELL.VSH']), 'shell-cover':dict(files={'/config.vsh':cover,'/COVER.VSH':COVER}),
 'theme-broken':dict(files={'/THEMES/DARK.VSH':b'var DARK = {{{'}), 'theme-missing':dict(rm=['/THEMES/DARK.VSH']),
 'wallpaper-garbage':dict(files={'/WALLPAPR.JPG':G}), 'wallpaper-trunc':dict(files={'/WALLPAPR.JPG':open(STO+'WALLPAPR.JPG','rb').read()[:20000]}),
 'fonts-garbage':dict(files={'/FONTS/'+f:G for f in os.listdir(STO+'FONTS') if f.lower().endswith('ttf')}),
 'greeter-black':dict(files={'/etc/greeter.vsh':b'set LOGIN_BACKGROUND = #000000;\nset LOGIN_TEXT = #000000;\n'}),
 'display-huge':dict(files={'/etc/display.cfg':b'VDS1\nmode *=60000x60000\n'}), 'display-tiny':dict(files={'/etc/display.cfg':b'VDS1\nmode *=8x8\nscale=300\n'}),
 'cfgs-garbage':dict(files={'/etc/'+f:G for f in ('timezone.cfg','sound.cfg','network.cfg','keyboard.cfg','registry.dat','policy.vdb','firewall.txt','owners.vdb','owners.bak')}),
 'users-garbage':dict(files={'/etc/users2.vdb':G,'/etc/users2.bak':G}),
 'drv-fault':dict(files=D('fault')), 'drv-spin':dict(files=D('spin')), 'drv-fail':dict(files=D('fail')),
 'uservsh-cover':dict(files={'/home/ann/user.vsh':cover.replace(b'COVER',b'home/ann/cover'),'/home/ann/cover.VSH':COVER}),
 'k-preroot':dict(gdb=('VEIL_OS::hal::pci::init$',UD2)), 'k-net-panic':dict(gdb=('VEIL_OS::net::tls::init$',UD2)),
 'k-init-hang':dict(gdb=('VEIL_OS::gui::compositor::init$',SPIN)), 'k-desk-panic':dict(gdb=('VEIL_OS::userland::apps::load_config_vsh$',UD2)),
 'k-desk-hang':dict(gdb=('VEIL_OS::userland::apps::load_config_vsh$',SPIN)),
}
def run(name,fw='uefi'):
    c=CASES[name]; img=f'{OUT}/sv-{name}.img'; subprocess.run(['cp','--sparse=always',f'{S}/base/gold-{fw}.img',img],check=True)
    put(img,fw,c.get('files',{}),c.get('rm',()))
    vm=VM('sv-'+name,fw,img,gdb='gdb' in c); res=[]
    if 'gdb' in c:
        g=Gdb(vm); T=threading.Thread(target=lambda: res.append(g.inject(sym(c['gdb'][0]),c['gdb'][1],50))); T.start()
    up=vm.wait('gui_refresh_task started|KERNEL PANIC',28); time.sleep(3); vm.shot('a')
    if up and 'PANIC' not in up.group(0):
        vm.key('ret'); time.sleep(.6); vm.text('secret99'); vm.key('ret'); vm.wait('config.vsh (loaded|not)|KERNEL PANIC|not valid',10); time.sleep(4); vm.shot('b')
    l=vm.log(); vm.kill(); os.remove(img)
    keep=[x[:170] for x in l.splitlines() if re.search(r'PANIC|panicked|VSCRIPT|SHELL\]|\[SECLOG\]|SIGNIN|FONT|requested|not used|\[USERS|WATCHDOG|ERROR',x)]
    i=l.find('KERNEL PANIC'); 
    return name, up and up.group(0), l.count('GUI] perf'), keep[-6:], (l[i:i+260] if i>0 else '')
if __name__=='__main__':
    sym('main') if 0 else sym('VEIL_OS::kernel_main')
    names=sys.argv[1:] or list(CASES)
    with cf.ThreadPoolExecutor(3) as ex:
        for r in ex.map(run,names):
            print('==',r[0],'|',r[1],'| perf lines',r[2]); [print('    ',k) for k in r[3]]; r[4] and print('   >',r[4].replace('\n',' '))
