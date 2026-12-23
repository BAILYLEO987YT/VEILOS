from suite2 import *
def mouse(v,x,y):
    ev=lambda ax,d:v.cmd('input-send-event',events=[{'type':'rel','data':{'axis':ax,'value':d}}])
    for _ in range(14): ev('x',-100); ev('y',-100); time.sleep(.02)
    time.sleep(.2)
    while x>0 or y>0:
        dx,dy=min(x,50),min(y,50); v.cmd('input-send-event',events=[{'type':'rel','data':{'axis':'x','value':dx}},{'type':'rel','data':{'axis':'y','value':dy}}]); x-=dx; y-=dy; time.sleep(.03)
    time.sleep(.3)
def click(v):
    for d in (True,False): v.cmd('input-send-event',events=[{'type':'btn','data':{'down':d,'button':'left'}}]); time.sleep(.15)
def c_settings(fw,at=None):
    n='set-'+fw; img=disk(n,fw,{'/home/ann/user.vsh':b'on_event login(user) { open_settings("system"); }\n'}); v=boot(n,fw,img); desktop(v); time.sleep(1); v.shot('page')
    if at:
        mouse(v,*at); v.shot('hover'); click(v); time.sleep(1); v.shot('ask'); click(v); m=v.wait('starting in safe mode',30); up=v.wait('gui_refresh',30); time.sleep(3); v.shot('safe'); ok('Settings: Restart in safe mode',fw,safe=bool(m and up))
    v.kill(); os.remove(img)
def c_two(fw):
    """An admin with two sign-in steps: both are needed."""
    n='two-'+fw; img=disk(n,fw); t=get(img,fw,'/etc/users2.vdb').decode(); L=t.splitlines(); an=next(i for i,l in enumerate(L) if l.startswith('user=ann')); bo=next(l for l in L if l.startswith('user=bob'))
    st=lambda l:next(f for f in l.split('\t') if f.startswith('steps='))[6:]
    L[an]=L[an].replace('steps='+st(L[an]),'steps='+st(L[an])+';'+st(bo)); put(img,fw,{'/etc/users2.vdb':('\n'.join(L)+'\n').encode()})
    v,_=to_recovery(n,fw,img,key=True); v.key('5'); v.key('ret'); time.sleep(.5); v.text('ann'); v.key('ret'); v.text('secret99'); v.key('ret'); time.sleep(1.2); v.shot('one'); a=v.log().count('signed in to recovery'); time.sleep(2)
    v.text('secret99'); v.key('down'); v.text('bobpass77'); v.shot('both'); v.key('ret'); time.sleep(2); v.shot('in'); b=v.log().count('signed in to recovery'); v.kill(); ok('two sign-in steps',fw,one_refused=a==0,both=b==1); os.remove(img)
def c_full(fw):
    """No room for the copies: nothing is changed."""
    n='full-'+fw; bad=b'var DARK = {{{'+b' '*200000; img=disk(n,fw,{'/THEMES/DARK.VSH':bad}); o=off(fw,img)
    free=int(re.sub(r'[^0-9]','',subprocess.run(['mdir','-i',f'{img}@@{o}','::/'],capture_output=True,text=True).stdout.split('bytes free')[0].splitlines()[-1]))
    f=f'{img}.fill'; open(f,'wb').truncate(free-28*4096); r=subprocess.run(['mcopy','-i',f'{img}@@{o}',f,'::/FILL.BIN'],capture_output=True,text=True); os.remove(f)
    v,_=to_recovery(n,fw,img,key=True); restore(v,'full'); v.kill(); same=get(img,fw,'/THEMES/DARK.VSH')==bad
    left=subprocess.run(['mdir','-/','-b','-i',f'{img}@@{off(fw,img)}','::/etc/recovery'],capture_output=True,text=True).stdout.strip(); ok('disk full: the restore changes nothing',fw,no_leftovers=left in('','::/etc/recovery/'),filled=r.returncode==0,same=same); os.remove(img)
def c_guestsafe(fw):
    """Safe mode as the guest and as a standard account: same rights as ever."""
    n='gsafe-'+fw; img=disk(n,fw); v,_=to_recovery(n,fw,img,key=True); v.key('2'); v.key('ret'); v.wait('gui_refresh',40); time.sleep(2.5); v.key('left'); v.key('ret'); time.sleep(.7); v.key('ret'); v.wait('running:',15); time.sleep(2)
    v.key('meta_l'); time.sleep(.6); v.key('down'); time.sleep(.2); v.key('ret'); time.sleep(2.5); v.text('whoami\nrecovery driver virtio-net off\nrm /config.vsh\nusers\n'); time.sleep(2); v.shot('guest'); v.kill()
    ok('guest in safe mode',fw,driver=get(img,fw,'/etc/drivers.off') is None,file=get(img,fw,'/config.vsh')==open(STO+'config.vsh','rb').read()); os.remove(img)
F3=dict(settings=c_settings,two=c_two,full=c_full,guest=c_guestsafe)
if __name__=='__main__':
    sym('VEIL_OS::kernel_main'); a=sys.argv[1:]; fws=[x for x in a if x in('uefi','bios')] or ['uefi','bios']; pick=[x for x in a if x not in fws]
    par([functools.partial(F3[k],fw) for k in F3 if not pick or k in pick for fw in fws],4)
