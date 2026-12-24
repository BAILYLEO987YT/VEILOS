"""The Settings button, a RAM-disk image (build.sh new; tools/build.sh --ramdisk 128M, images copied to new/), and failures before the volume is mounted, which can't be counted."""
from suite3 import *
def c_button(fw):
    n='btn-'+fw; img=disk(n,fw); v=boot(n,fw,img); desktop(v); v.key('meta_l'); time.sleep(.8)
    # Settings' row in the Start menu.
    for _ in range([m for m in re.findall(r'add element.button\((Menu\w+),', sh.decode())].index('MenuSettings')): v.key('down')
    v.key('ret'); time.sleep(1.5); mouse(v,645,82); click(v); time.sleep(1); v.shot('system'); mouse(v,500,378); click(v); time.sleep(.8); v.shot('ask'); once='SESSION] Restart' in v.log(); click(v)
    m=v.wait('starting in safe mode',30); up=v.wait('gui_refresh',30); time.sleep(3); v.shot('safe'); v.kill(); ok('Settings: Restart in safe mode',fw,asks_twice=not once,safe=bool(m and up)); os.remove(img)
def c_ram(fw):
    n='ram-'+fw; img=f'{OUT}/{n}.img'; subprocess.run(['cp','--sparse=always',f'{S}/new/veilos-{fw}-ram.img',img],check=True)
    v,_=to_recovery(n,fw,img,key=True,load=170); v.key('6'); v.key('ret'); time.sleep(.5); rec_signin(v); v.shot('noaccounts'); v.key('esc'); time.sleep(.3); v.key('2'); v.key('ret'); m=v.wait('gui_refresh|PANIC',40); time.sleep(3); v.shot('safe'); l=v.log(); v.kill()
    v=boot(n,fw,img); u=v.wait(UP,170); v.kill(); ok('RAM disk: recovery, safe mode, normal start',fw,safe=bool(m) and 'gui' in m.group(0) and 'starting in safe mode' in l,normal='gui' in u.group(0)); os.remove(img)
def c_early(fw):
    n='early-'+fw; img=disk(n,fw); inj=(r'VEIL_OS::hal::pci::init$',UD2); p=[fail_boot(n,fw,img,inj) for _ in range(2)]; none=get(img,fw,'/etc/boot.state'); v=boot(n,fw,img); u=v.wait(UP,40).group(0); v.kill(); ok('panic before the disk: screen says so, not counted',fw,panics=all(p),no_record=none is None,then_starts='gui' in u); os.remove(img)
def c_novol(fw):
    n='novol-'+fw; img=disk(n,fw,rm=['/VEILOS.VOL']); v=boot(n,fw,img); m=v.wait('no VEILOS system volume|gui_refresh',40); time.sleep(1.5); v.shot('stop'); v.kill(); ok('no VEILOS volume: stops, nothing written',fw,stops='no VEILOS' in m.group(0),nothing=get(img,fw,'/etc/boot.state') is None); os.remove(img)
F4=dict(button=c_button,ram=c_ram,early=c_early,novol=c_novol)
if __name__=='__main__':
    sym('VEIL_OS::kernel_main'); a=sys.argv[1:]; fws=[x for x in a if x in('uefi','bios')] or ['uefi','bios']; pick=[x for x in a if x not in fws]
    par([functools.partial(F4[k],fw) for k in F4 if not pick or k in pick for fw in fws],4)
