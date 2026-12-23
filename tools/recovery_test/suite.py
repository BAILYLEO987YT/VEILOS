from lib import *
import functools
RES=[]
def boot(n,fw,img,inj=None,**k):
    v=VM(n,fw,img,gdb=bool(inj),**k)
    if inj:
        g=Gdb(v); a=sym(inj[0]); t=threading.Thread(target=lambda:g.inject(a,inj[1],60),daemon=True); t.start()
    return v
UP='gui_refresh_task started|KERNEL PANIC|recovery screen: .*'
def fail_boot(n,fw,img,inj=None,login=False,secs=0):
    """One failing start, then the reset button / power cut."""
    v=boot(n,fw,img,inj); 
    if login:
        assert 'gui' in v.wait(UP,40).group(0); time.sleep(2.5); signin(v); v.wait('PANIC',4 if not secs else secs); time.sleep(1)
    else:
        m=v.wait('KERNEL PANIC',secs or 14); time.sleep(1.2)
    v.shot('fail'); p='PANIC' in v.log(); v.kill(); return p
def to_recovery(n,fw,img,key=False,inj=None,load=40,**k):
    v=boot(n,fw,img,inj,**k)
    if key: assert v.wait('SSE enabled',load),(n,'kernel not reached'); v.key('f8')
    m=v.wait('recovery screen: .*|gui_refresh_task started|PANIC',40); assert m and 'recovery' in m.group(0),(n,fw,m and m.group(0)); time.sleep(1.2); v.shot('rec'); return v,m.group(0)
def desktop(v,good=False,user=None):
    m=v.wait('gui_refresh_task started|PANIC',40); assert m and 'gui' in m.group(0),(v.name,m and m.group(0)); time.sleep(2.5); v.shot('login'); signin(v); r=v.wait(r'running: (\d+) elements',15); time.sleep(3); v.shot('desk')
    g=v.wait('a good start',30) if good else None
    return r and int(r.group(1)), bool(g)
def ok(case,fw,**k): print('PASS' if all(k.values()) else 'FAIL',case,fw,k,flush=True)
def driver_off(v,name_row=0,tag='drv'):
    v.key('5'); v.key('ret'); time.sleep(.6); rec_signin(v); v.shot(tag+'0')
    for _ in range(name_row): v.key('down')
    v.key('spc'); time.sleep(.8); v.shot(tag); v.key('esc'); time.sleep(.5)
NET=r'VEIL_OS::net::network::probe_virtio_net'; DISP=r'VEIL_OS::gfx::graphics::probe_display'; CFG=r'VEIL_OS::gui::personal::config_done$'; CORE=r'VEIL_OS::gui::compositor::init$'
def c_drv_fault(fw,what='fault',secs=0):
    n=f'drv-{what}-{fw}'; img=disk(n,fw,D(what)); p=[fail_boot(n,fw,img) for _ in range(2)]
    v,why=to_recovery(n,fw,img); v.key('4'); v.key('ret'); time.sleep(.8); v.shot('why'); v.key('ret'); time.sleep(.4)
    st=state(img,fw)
    rows={'fault':2,'spin':2}[what]; driver_off(v,rows); v.key('1'); v.key('ret'); el,good=desktop(v,True); l=v.log(); v.kill()
    ok('driver '+what,fw,failed_as_expected=(p==[what=='fault']*2),named=what in st,off=f'windows {what}' in (get(img,fw,'/etc/drivers.off') or b'').decode(),refused=f'{what} is turned off' in l,shell=(el or 0)>100,good=good,cleared='starts=0' in state(img,fw)); os.remove(img)
def c_drv_safe(fw):
    n='drvsafe-'+fw; img=disk(n,fw,D('spin')); [fail_boot(n,fw,img,secs=9) for _ in range(2)]
    v,_=to_recovery(n,fw,img); v.key('ret'); el,_=desktop(v); l=v.log(); v.kill()
    ok('driver spin -> safe mode',fw,refused="aren't loaded in safe mode" in l,shell=(el or 0)>100,unchanged=get(img,fw,'/etc/drivers.off') is None); os.remove(img)
def c_net(fw):
    n='net-'+fw; img=disk(n,fw); p=[fail_boot(n,fw,img,(NET,UD2)) for _ in range(2)]
    st0=state(img,fw); v,_=to_recovery(n,fw,img,inj=(NET,UD2)); driver_off(v,0); v.key('1'); v.key('ret'); el,g=desktop(v,True); v.kill()
    ok('VEILOS net driver panics',fw,panicked=all(p),step='driver virtio-net' in st0,off=b'veilos virtio-net' in get(img,fw,'/etc/drivers.off'),shell=(el or 0)>100,good=g); os.remove(img)
def c_disp(fw):
    n='disp-'+fw; img=disk(n,fw); [fail_boot(n,fw,img,(DISP,SPIN),secs=8) for _ in range(2)]
    v,_=to_recovery(n,fw,img,inj=(DISP,SPIN)); st=state(img,fw); v.key('ret'); el,_=desktop(v); v.kill()
    ok('display driver hangs -> safe mode',fw,hang_named='driver bochs-lfb' in st,shell=(el or 0)>100); os.remove(img)
def c_desk(fw,code,tag):
    n=f'desk{tag}-'+fw; img=disk(n,fw); p=[fail_boot(n,fw,img,(CFG,code),login=True) for _ in range(2)]
    st=state(img,fw); v,_=to_recovery(n,fw,img,inj=(CFG,code)); v.key('ret'); el,_=desktop(v); st2=state(img,fw); v.kill()
    ok(f'desktop {tag} after sign-in -> safe mode',fw,failed=(p==[tag=='panic']*2),phase='phase=desktop' in st,shell=(el or 0)>100,recorded='fail=' in st2); os.remove(img)
def c_core(fw):
    n='core-'+fw; img=disk(n,fw); p=[fail_boot(n,fw,img,(CORE,UD2)) for _ in range(2)]
    v,_=to_recovery(n,fw,img,inj=(CORE,UD2)); v.key('ret'); a=v.wait('PANIC',30); time.sleep(1); v.kill()
    v,w=to_recovery(n,fw,img); v.key('8'); v.key('ret')
    try: v.p.wait(8); off_=True
    except Exception: off_=False; v.kill()
    ok('kernel itself panics',fw,panics=all(p),safe_too=bool(a),recovery_again='SafeFailed' in w,powers_off=off_,build='|3|none' in state(img,fw)); os.remove(img)
ALL={}
for fw in ('uefi','bios'):
    for nme,f in dict(fault=functools.partial(c_drv_fault,what='fault'),spin=functools.partial(c_drv_fault,what='spin'),drvsafe=c_drv_safe,net=c_net,disp=c_disp,deskp=functools.partial(c_desk,code=UD2,tag='panic'),deskh=functools.partial(c_desk,code=SPIN,tag='hang'),core=c_core).items(): ALL[f'{nme}-{fw}']=functools.partial(f,fw)
if __name__=='__main__':
    sym('VEIL_OS::kernel_main'); names=[a for a in ALL if not sys.argv[1:] or any(x in a for x in sys.argv[1:])]
    par([ALL[a] for a in names],4)
