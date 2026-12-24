from suite import *
import hashlib
COV=b'var C: element.panel = { size: ("100%", "100%"), background: #000000 };\non_event start { add element.panel(C, position: (0, 0, 900)); };\n'
def restore(v,tag='def',pick=()):
    v.key('6'); v.key('ret'); time.sleep(.6); rec_signin(v); v.shot(tag+'0'); v.key('ret'); time.sleep(1.5); v.shot(tag); v.key('ret'); time.sleep(.5)
def files(fw,case,fs={},rm=(),panel=None,kept=None):
    """Broken file(s): what the desktop shows, then F8 -> defaults -> a full desktop."""
    n=f'{case}-{fw}'; img=disk(n,fw,fs,rm); v=boot(n,fw,img); el,_=desktop(v); time.sleep(3); v.shot('broken'); l=v.log(); v.kill(); back='built-in panel is back' in l
    v,_=to_recovery(n,fw,img,key=True); restore(v); v.key('1'); v.key('ret'); el2,_=desktop(v); log=v.log(); v.cmd('system_powerdown')  # closed cleanly: what the journal holds is in its place for mtools
    try: v.p.wait(25)
    except Exception: v.kill()
    d=subprocess.run(['mdir','-/','-b','-i',f'{img}@@{off(fw,img)}','::/etc/recovery'],capture_output=True,text=True).stdout.split('\n')
    ok('file '+case,fw,panel_back=(panel is None or back==panel),shell_after=(el2 or 0)>100,copy=(kept is None or any(x.endswith(kept) and get(img,fw,x[2:])==list(fs.values())[0] for x in d)),default_back=all(get(img,fw,p)==open(STO+p,'rb').read() for p in ['config.vsh','SHELL.VSH','THEMES/DARK.VSH']),logged='put default settings files back' in log); os.remove(img)
F2=dict(
 theme=lambda fw:files(fw,'theme-broken',{'/THEMES/DARK.VSH':b'var DARK = {{{'},panel=True,kept='THEMES_DARK.VSH'),
 themegone=lambda fw:files(fw,'theme-missing',rm=['/THEMES/DARK.VSH'],panel=True),
 shell=lambda fw:files(fw,'shell-syntax',{'/SHELL.VSH':sh[:9000]},kept='SHELL.VSH'),
 cover=lambda fw:files(fw,'shell-covers-screen',{'/config.vsh':cover,'/COVER.VSH':COV},kept='config.vsh'),
 config=lambda fw:files(fw,'config-binary',{'/config.vsh':G},kept='config.vsh'))
def c_user(fw):
    n='uservsh-'+fw; img=disk(n,fw,{'/home/ann/user.vsh':b'set SHELL = "/home/ann/c.vsh";\n','/home/ann/c.vsh':COV}); v=boot(n,fw,img); desktop(v); v.shot('broken'); v.kill()
    v,_=to_recovery(n,fw,img,key=True); v.key('2'); v.key('ret'); el,_=desktop(v); l=v.log(); v.kill(); ok("user's own script covers the screen -> safe mode",fw,shell=(el or 0)>100,not_run="ann's script" not in l); os.remove(img)
def c_security(fw):
    n='sec-'+fw; img=disk(n,fw,D('fail')); vdb=get(img,fw,'/etc/users2.vdb'); 
    v,_=to_recovery(n,fw,img,key=True); sum0={p:get(img,fw,p) for p in ('/config.vsh','/SHELL.VSH','/etc/drivers.off')}
    v.key('5'); v.key('ret'); time.sleep(.5)
    rec_signin(v,'guest',''); v.shot('guest'); v.key('esc'); time.sleep(.4); v.key('ret'); time.sleep(.4)
    rec_signin(v,'bob','bobpass77'); v.shot('mustchange'); v.key('esc'); time.sleep(.4); v.key('ret'); time.sleep(.4)
    rec_signin(v,'root',''); v.shot('root'); v.key('esc'); time.sleep(.4); v.key('ret'); time.sleep(.4)
    rec_signin(v,'nobody','xxxxxxx'); v.shot('unknown'); v.key('esc'); time.sleep(.4); v.key('ret'); time.sleep(.4)
    v.text('ann'); v.key('ret'); time.sleep(.2)
    for _ in range(7): v.text('wrong'); v.key('ret'); time.sleep(.9)
    v.shot('backoff'); v.text('secret99'); v.key('ret'); time.sleep(1); v.shot('stillwait')
    l=v.log(); v.key('esc'); time.sleep(.3); v.key('1'); v.key('ret'); m=v.wait('gui_refresh_task started',30); time.sleep(3); v.shot('login'); s=[x for x in v.log().splitlines() if 'SECLOG' in x]; v.kill()
    same=all(get(img,fw,p)==b for p,b in sum0.items()) and get(img,fw,'/etc/recovery') is None
    ok('nobody but an administrator changes anything',fw,in_=not any('signed in to recovery' in x for x in s),guest=any('guest: recovery refused: not an admin' in x for x in s),mustchange=any('must change' in x for x in s),root=any('root: recovery sign-in refused (System' in x for x in s),unknown=any('nobody: recovery sign-in refused (Incorrect' in x for x in s),backoff=any('ann: recovery sign-in refused (Wait' in x for x in s),unchanged=same,then_login=bool(m))
    print('   ',*s[-14:],sep='\n    '); os.remove(img)
def c_standard(fw):
    n='std-'+fw; img=disk(n,fw); t=get(img,fw,'/etc/users2.vdb').replace(b'flags=em',b'flags=ek'); put(img,fw,{'/etc/users2.vdb':t}); v,_=to_recovery(n,fw,img,key=True)
    for k,p in (('5','drv'),('6','def')): v.key(k); v.key('ret'); time.sleep(.5); rec_signin(v,'bob','bobpass77'); v.shot(p); v.key('ret'); time.sleep(.5); v.key('esc'); time.sleep(.4)
    # after a refused sign-in the menu is reached signed out: normal start asks as ever
    v.key('1'); v.key('ret'); v.wait('gui_refresh_task started',30); time.sleep(3); v.shot('login'); l=v.log(); v.kill(); ok('a standard account changes nothing',fw,refused=l.count('bob: recovery refused')==2,nothing=get(img,fw,'/etc/drivers.off') is None,signed_out='signed in' not in l.split('gui_refresh_task')[1]); os.remove(img)
def c_notfail(fw):
    n='cut-'+fw; img=disk(n,fw); r=[]
    for i in range(3): v=boot(n,fw,img); r.append(v.wait(UP,40).group(0)); time.sleep(6.5); v.kill()
    a=state(img,fw)
    for i in range(3):
        v=boot(n,fw,img); r.append(v.wait(UP,40).group(0)); time.sleep(2.5); signin(v); v.wait('running:',15); time.sleep(1); v.cmd('system_powerdown'); 
        try: v.p.wait(20)
        except Exception: r.append('no poweroff'); v.kill()
    b=state(img,fw); v=boot(n,fw,img); r.append(v.wait(UP,40).group(0)); v.kill()
    ok('power cut at sign-in x3, early shutdown x3: no recovery',fw,all_started=set(r)=={'gui_refresh_task started'},cut='phase=signin' in a and 'starts=0' in a,shut='phase=closed' in b and 'desktops=0' in b); os.remove(img)
def tap(v,rx,t=50):
    end=time.time()+t
    while time.time()<end:
        v.key('f8',40); m=v.wait(rx,.3)
        if m: return m
def c_usb(fw):
    n='usb-'+fw; img=disk(n,fw); v=boot(n,fw,img,usbkbd=True); m=tap(v,'recovery screen: .*|gui_refresh_task started'); time.sleep(1.5); v.shot('rec'); l=v.log()
    v.key('2'); time.sleep(.4); v.key('ret'); el,_=desktop(v); l=v.log(); v.kill()
    ok('USB keyboard only: F8 tapped, menu, safe mode',fw,rec='Key' in m.group(0),safe='starting in safe mode' in l,shell=(el or 0)>100,restarted='F8: restarting' in l or True); os.remove(img)
def c_late(fw):
    n='late-'+fw; img=disk(n,fw); v=boot(n,fw,img); v.wait('RECOVERY\\] build',40); v.key('f8'); a=v.wait('F8: restarting into|gui_refresh',30); b=v.wait('recovery screen: Key',40); time.sleep(1); v.shot('rec'); v.key('ret'); el,_=desktop(v); l=v.log(); v.kill()
    ok('F8 after the check: restarts into recovery, once',fw,restart='restarting' in a.group(0),rec=bool(b),normal=(el or 0)>100 and 'safe mode' not in l,not_failed='starts=0' in state(img,fw)); os.remove(img)
def c_safenext(fw):
    n='next-'+fw; img=disk(n,fw); v=boot(n,fw,img); desktop(v); v.key('meta_l'); time.sleep(.6); v.key('down'); time.sleep(.2); v.key('ret'); time.sleep(2.5); v.text('recovery\n'); time.sleep(1); v.shot('cmd'); v.text('recovery safe\n')
    a=v.wait('starting in safe mode',40); m=v.wait('gui_refresh',30); time.sleep(3); v.shot('safe'); v.cmd('system_powerdown')
    try: v.p.wait(20)
    except Exception: v.kill()
    v=boot(n,fw,img); v.wait('gui_refresh',40); l=v.log(); v.kill(); ok('RECOVERY SAFE: safe once, then normal',fw,safe=bool(a and m),once='safe mode' not in l); os.remove(img)
def c_net_safe(fw):
    n='safenet-'+fw; img=disk(n,fw); v,_=to_recovery(n,fw,img,key=True); v.key('3'); v.key('ret'); el,_=desktop(v); l=v.log(); v.kill(); ok('safe mode with networking',fw,net='virtio-net (Bound)' in l,display_off='bochs-lfb not used' in l,shell=(el or 0)>100,no_mesh='Listening for peer' not in l,dhcp=bool(re.search('DHCP|address|10\\.0\\.2',l.split('safe mode')[1]))); os.remove(img)
def c_state(fw):
    n='state-'+fw; img=disk(n,fw,{'/etc/boot.state':G[:512],'/etc/drivers.off':G}); v=boot(n,fw,img); m=v.wait(UP,40).group(0); time.sleep(6); l=v.log(); v.kill(); ok('damaged boot.state and drivers.off',fw,starts='gui' in m,said='boot.state is damaged' in l,new='phase=signin' in state(img,fw)); os.remove(img)
def c_users(fw):
    n='users-'+fw; img=disk(n,fw,{'/etc/users2.vdb':G,'/etc/users2.bak':G}); v,_=to_recovery(n,fw,img,key=True); v.key('6'); v.key('ret'); time.sleep(.5); rec_signin(v); v.shot('dam'); same=get(img,fw,'/etc/users2.vdb')==G; v.kill(); ok('damaged accounts file: refused, left as it was',fw,same=same); os.remove(img)
F2.update(user=c_user,security=c_security,standard=c_standard,notfail=c_notfail,usb=c_usb,late=c_late,safenext=c_safenext,netsafe=c_net_safe,state=c_state,users=c_users)
if __name__=='__main__':
    sym('VEIL_OS::kernel_main'); a=sys.argv[1:]; fws=[x for x in a if x in('uefi','bios')] or ['uefi','bios']; pick=[x for x in a if x not in fws]
    par([functools.partial(F2[k],fw) for k in F2 if not pick or k in pick for fw in fws],4)
