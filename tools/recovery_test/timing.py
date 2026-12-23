from lib import *
import statistics as st
fw=sys.argv[1]; N=int(sys.argv[2]); imgs={}
imgs['new']=disk('t-new-'+fw,fw); o=f'{OUT}/t-old-{fw}.img'; subprocess.run(['cp','--sparse=always',f'{S}/base/gold-{fw}.img',o],check=True); imgs['old']=o
r={'new':[],'old':[]}
for i in range(N):
    for k in (('old','new') if i%2 else ('new','old')):
        v=VM(f't-{k}-{fw}',fw,imgs[k]); v.wait('gui_refresh_task started',40); m=v.wait(r'TICKS\s+= (\d+)',10); r[k].append(int(m.group(1))); time.sleep(.2); v.kill()
for k in r: x=r[k][1:]; print(fw,k,'first',r[k][0],'then median',st.median(x),'mean %.0f sd %.0f'%(st.mean(x),st.stdev(x)),x)
