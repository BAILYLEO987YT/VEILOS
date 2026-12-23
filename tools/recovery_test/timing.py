from lib import *
import statistics as st
fw=sys.argv[1]; N=int(sys.argv[2]); imgs={}
imgs['new']=disk('t-new-'+fw,fw); imgs['old']=disk('t-old-'+fw,fw,kernel='base')
r={'new':[],'old':[]}
# Killing a start as soon as it is timed is a failed start: put a good record back.
v=VM(f't-new-{fw}',fw,imgs['new']); v.wait('gui_refresh_task started',40); time.sleep(6.5); v.kill(); good=get(imgs['new'],fw,'/etc/boot.state'); assert b'phase=signin' in good
for i in range(N):
    for k in (('old','new') if i%2 else ('new','old')):
        v=VM(f't-{k}-{fw}',fw,imgs[k]); v.wait('gui_refresh_task started',40); m=v.wait(r'TICKS\s+= (\d+)',10); r[k].append(int(m.group(1))); time.sleep(.2); v.kill()
        if k=='new': put(imgs[k],fw,{'/etc/boot.state':good})
for k in r: x=r[k][1:]; print(fw,k,'first',r[k][0],'then median',st.median(x),'mean %.0f sd %.0f'%(st.mean(x),st.stdev(x)),x)
